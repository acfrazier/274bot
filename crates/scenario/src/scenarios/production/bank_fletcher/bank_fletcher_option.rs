use super::*;

#[derive(Clone, Copy)]
pub(crate) struct BankFletcherOption {
    pub(crate) name: &'static str,
    pub(crate) inject: &'static [ScriptSettingInject],
    pub(crate) primary_alias: &'static str,
    pub(crate) primary_id: i32,
    pub(crate) primary_carried: i32,
    pub(crate) primary_banked: i32,
    pub(crate) primary_restocked: i32,
    pub(crate) secondary: Option<(&'static str, i32, i32, i32, i32)>,
    pub(crate) product_id: i32,
    pub(crate) first_product_count: i32,
    pub(crate) keep_knife: bool,
}

pub(crate) fn bank_fletcher_option_scenario(option: BankFletcherOption) -> Scenario {
    let BankFletcherOption {
        name,
        inject,
        product_id,
        ..
    } = option;
    let mut steps = script_live_seed_steps();
    steps.push(bank_fletcher_seed_step(option));
    steps.extend(bank_fletcher_seed_watch_steps(option));
    steps.extend(bank_fletcher_cycle_watch_steps(option));
    Scenario {
        name,
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof: Proof::ItemId {
            id: product_id,
            count: 1,
        },
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: SCRIPT_GOLD_DEADLINE,
            start_script: Some("BankFletcher"),
            script_settings_inject: Some(inject),
            terminal_shot: Some(name),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}

fn bank_fletcher_seed_step(option: BankFletcherOption) -> Step {
    let BankFletcherOption {
        primary_alias,
        primary_carried,
        primary_banked,
        secondary,
        keep_knife,
        ..
    } = option;
    let bank = VARROCK_WEST_BANK;
    Step {
        name: "seed exact BankFletcher option inputs and bank stock before Start",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, "~clearinv");
                cheat(c, "setstat fletching 1");
                if keep_knife {
                    cheat(c, "give knife 1");
                }
                cheat(c, &format!("give {primary_alias} {primary_carried}"));
                cheat(c, &format!("givebank {primary_alias} {primary_banked}"));
                if let Some((alias, _, carried, banked, _)) = secondary {
                    cheat(c, &format!("give {alias} {carried}"));
                    cheat(c, &format!("givebank {alias} {banked}"));
                }
                cheat(c, &tele_args(bank.level, bank.x, bank.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: bank.x,
                z: bank.z,
                level: bank.level,
                radius: 6,
            },
            budget_ticks: 200,
        },
    }
}

fn bank_fletcher_seed_watch_steps(option: BankFletcherOption) -> Vec<Step> {
    let BankFletcherOption {
        primary_id,
        primary_carried,
        primary_banked,
        secondary,
        product_id,
        keep_knife,
        ..
    } = option;
    let mut steps = Vec::new();
    steps.push(bank_fletcher_watch(
        "confirm Fletching 1 before Start",
        Proof::Stat { id: 9, min: 1 },
    ));
    if keep_knife {
        steps.push(bank_fletcher_watch(
            "confirm the knife before Start",
            Proof::ItemId {
                id: KNIFE_ID,
                count: 1,
            },
        ));
    }
    steps.push(bank_fletcher_watch(
        "confirm the exact primary input before Start",
        Proof::ItemId {
            id: primary_id,
            count: primary_carried,
        },
    ));
    if let Some((_, id, carried, _, _)) = secondary {
        steps.push(bank_fletcher_watch(
            "confirm the exact secondary input before Start",
            Proof::ItemId { id, count: carried },
        ));
    }
    steps.push(bank_fletcher_watch(
        "confirm no seeded product in pack before Start",
        Proof::ItemIdAtMost {
            id: product_id,
            count: 0,
        },
    ));
    steps.push(bank_fletcher_open_seed_bank(
        "open and acknowledge the exact primary seed bank",
        Proof::BankItemId {
            id: primary_id,
            count: primary_banked,
        },
    ));
    if let Some((_, id, _, banked, _)) = secondary {
        steps.push(bank_fletcher_watch(
            "acknowledge the exact secondary seed bank",
            Proof::BankItemId { id, count: banked },
        ));
    }
    steps.push(bank_fletcher_watch(
        "acknowledge no seeded product in bank",
        Proof::BankItemIdAtMost {
            id: product_id,
            count: 0,
        },
    ));
    steps.push(bank_fletcher_close_seed_bank());
    steps.push(start_catalog_step());
    steps
}

fn bank_fletcher_cycle_watch_steps(option: BankFletcherOption) -> Vec<Step> {
    let BankFletcherOption {
        primary_id,
        primary_banked,
        primary_restocked,
        secondary,
        product_id,
        first_product_count,
        ..
    } = option;
    let mut steps = Vec::new();
    for (step_name, arm) in [
        (
            "watch Fletching XP from the first exact input batch",
            Proof::StatXpGain { id: 9, min: 1 },
        ),
        (
            "watch the exact first product batch",
            Proof::ItemId {
                id: product_id,
                count: first_product_count,
            },
        ),
        (
            "watch the primary input consumed",
            Proof::ItemIdAtMost {
                id: primary_id,
                count: 0,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    if let Some((_, id, _, _, _)) = secondary {
        steps.push(bank_fletcher_watch(
            "watch the secondary input consumed",
            Proof::ItemIdAtMost { id, count: 0 },
        ));
    }
    steps.push(bank_fletcher_watch(
        "watch the exact product batch enter a fresh bank",
        Proof::BankItemId {
            id: product_id,
            count: first_product_count,
        },
    ));
    steps.push(bank_fletcher_watch(
        "watch the product leave the pack after deposit",
        Proof::ItemIdAtMost {
            id: product_id,
            count: 0,
        },
    ));
    steps.push(bank_fletcher_watch(
        "watch fresh primary input restocked",
        Proof::ItemId {
            id: primary_id,
            count: primary_restocked,
        },
    ));
    steps.push(bank_fletcher_watch(
        "watch primary bank stock decrease on restock",
        Proof::BankItemIdAtMost {
            id: primary_id,
            count: primary_banked - primary_restocked,
        },
    ));
    if let Some((_, id, _, banked, restocked)) = secondary {
        steps.push(bank_fletcher_watch(
            "watch fresh secondary input restocked",
            Proof::ItemId {
                id,
                count: restocked,
            },
        ));
        steps.push(bank_fletcher_watch(
            "watch secondary bank stock decrease on restock",
            Proof::BankItemIdAtMost {
                id,
                count: banked - restocked,
            },
        ));
    }
    steps.push(bank_fletcher_watch(
        "watch the script close its production bank",
        Proof::BankClosed,
    ));
    steps.push(bank_fletcher_watch(
        "watch fresh Fletching XP after the restock and closed return",
        Proof::FreshStatXpGain { id: 9, min: 1 },
    ));
    steps.push(bank_fletcher_watch(
        "watch further exact product after restock",
        Proof::ItemId {
            id: product_id,
            count: 1,
        },
    ));
    steps
}
