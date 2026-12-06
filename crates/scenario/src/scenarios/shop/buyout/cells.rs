//! ShopBuyout scenario cells: one [`Scenario`] per shop keeper, each a thin
//! [`super::shop_buyout_variant`] / [`super::shop_buyout_with_bank`] call over
//! the fixtures in [`super::shops`].

use super::*;

/// Aemad nonstackable ShopBuyout: selected `Vial of water` (obj 227) only.
/// Coin seed via ordinary booth deposit; product unseeded. Natural bank on
/// pack-full needSpaceFor; budget>perTrip permits resumed purchase.
pub(crate) fn shop_buyout_scenario() -> Scenario {
    shop_buyout_variant(ShopBuyoutVariantPlan {
        name: "shop_buyout",
        inject: SHOP_BUYOUT_INJECT,
        stand: AEMAD_STAND,
        booth: BuyoutBooth {
            bank_approach: AEMAD_BANK_APPROACH,
            booth: AEMAD_BANK_BOOTH,
            booth_id: AEMAD_BANK_BOOTH_ID,
        },
        keeper_name: "Aemad",
        product_id: VIAL_OF_WATER_ID,
        timing: SHOP_BUYOUT_DEFAULT_TIMING,
    })
}

/// Aubury stackable ShopBuyout: selected `Fire rune` (obj 554) only. Pack
/// fill does not bank an existing rune stack; natural bank is coins<100
/// after a real buy with remaining budget for withdraw+resume.
pub(crate) fn shop_buyout_aubury_scenario() -> Scenario {
    shop_buyout_variant(ShopBuyoutVariantPlan {
        name: "shop_buyout_aubury",
        inject: SHOP_BUYOUT_AUBURY_INJECT,
        stand: AUBURY_STAND,
        booth: BuyoutBooth {
            bank_approach: VARROCK_EAST_BANK_APPROACH,
            booth: VARROCK_EAST_BANK_BOOTH,
            booth_id: VARROCK_EAST_BANK_BOOTH_ID,
        },
        keeper_name: "Aubury",
        product_id: FIRE_RUNE_ID,
        timing: SHOP_BUYOUT_DEFAULT_TIMING,
    })
}

/// Lowe stackable ShopBuyout: selected `Bronze arrow` (obj 882) only. Same
/// Varrock East bank geometry as Aubury; coins<100 after real buy drives bank.
pub(crate) fn shop_buyout_lowe_scenario() -> Scenario {
    shop_buyout_variant(ShopBuyoutVariantPlan {
        name: "shop_buyout_lowe",
        inject: SHOP_BUYOUT_LOWE_INJECT,
        stand: LOWE_STAND,
        booth: BuyoutBooth {
            bank_approach: VARROCK_EAST_BANK_APPROACH,
            booth: VARROCK_EAST_BANK_BOOTH,
            booth_id: VARROCK_EAST_BANK_BOOTH_ID,
        },
        keeper_name: "Lowe",
        product_id: BRONZE_ARROW_ID,
        timing: SHOP_BUYOUT_DEFAULT_TIMING,
    })
}

/// Hickton stackable ShopBuyout: selected `Bronze arrow` (obj 882) only.
/// Catherby open booth 2213@2809,3442 with south approach 2809,3441.
pub(crate) fn shop_buyout_hickton_scenario() -> Scenario {
    shop_buyout_variant(ShopBuyoutVariantPlan {
        name: "shop_buyout_hickton",
        inject: SHOP_BUYOUT_HICKTON_INJECT,
        stand: HICKTON_STAND,
        booth: BuyoutBooth {
            bank_approach: CATHERBY_BANK_APPROACH,
            booth: CATHERBY_BANK_BOOTH,
            booth_id: CATHERBY_BANK_BOOTH_ID,
        },
        keeper_name: "Hickton",
        product_id: BRONZE_ARROW_ID,
        timing: SHOP_BUYOUT_DEFAULT_TIMING,
    })
}

/// Harry stackable ShopBuyout: selected `Fishing bait` (obj 313) only. Same
/// Catherby bank geometry as Hickton.
pub(crate) fn shop_buyout_harry_scenario() -> Scenario {
    shop_buyout_variant(ShopBuyoutVariantPlan {
        name: "shop_buyout_harry",
        inject: SHOP_BUYOUT_HARRY_INJECT,
        stand: HARRY_STAND,
        booth: BuyoutBooth {
            bank_approach: CATHERBY_BANK_APPROACH,
            booth: CATHERBY_BANK_BOOTH,
            booth_id: CATHERBY_BANK_BOOTH_ID,
        },
        keeper_name: "Harry",
        product_id: FISHING_BAIT_ID,
        timing: SHOP_BUYOUT_DEFAULT_TIMING,
    })
}

/// Betty stackable ShopBuyout: selected `Fire rune` (obj 554) only. Falador
/// West open booth 2213@2946,3367 with approach 2946,3368 (preset bankStand
/// 2946,3369 is Chebyshev 2). coins<100 after real buy drives bank.
/// Long Port Sarim↔Falador West travel uses [`SHOP_BUYOUT_BETTY_TIMING`].
pub(crate) fn shop_buyout_betty_scenario() -> Scenario {
    shop_buyout_variant(ShopBuyoutVariantPlan {
        name: "shop_buyout_betty",
        inject: SHOP_BUYOUT_BETTY_INJECT,
        stand: BETTY_STAND,
        booth: BuyoutBooth {
            bank_approach: FALADOR_WEST_BANK_APPROACH,
            booth: FALADOR_WEST_BANK_BOOTH,
            booth_id: FALADOR_WEST_BANK_BOOTH_ID,
        },
        keeper_name: "Betty",
        product_id: FIRE_RUNE_ID,
        timing: SHOP_BUYOUT_BETTY_TIMING,
    })
}

/// Gerrant stackable ShopBuyout: selected `Feather` (obj 314) only. Reuses
/// Draynor open booth 2213@3091,3243 with approach 3092,3243 (frozen bankStand).
pub(crate) fn shop_buyout_gerrant_scenario() -> Scenario {
    shop_buyout_variant(ShopBuyoutVariantPlan {
        name: "shop_buyout_gerrant",
        inject: SHOP_BUYOUT_GERRANT_INJECT,
        stand: GERRANT_STAND,
        booth: BuyoutBooth {
            bank_approach: DRAYNOR_BANK_APPROACH,
            booth: DRAYNOR_BANK_BOOTH,
            booth_id: DRAYNOR_BANK_BOOTH_ID,
        },
        keeper_name: "Gerrant",
        product_id: FEATHER_ID,
        timing: SHOP_BUYOUT_GERRANT_TIMING,
    })
}

/// Bob nonstackable ShopBuyout: selected `Steel axe` (obj 1353) only.
/// Long Lumbridge ↔ Draynor route uses [`SHOP_BUYOUT_BOB_TIMING`].
pub(crate) fn shop_buyout_bob_scenario() -> Scenario {
    shop_buyout_variant(ShopBuyoutVariantPlan {
        name: "shop_buyout_bob",
        inject: SHOP_BUYOUT_BOB_INJECT,
        stand: BOB_STAND,
        booth: BuyoutBooth {
            bank_approach: DRAYNOR_BANK_APPROACH,
            booth: DRAYNOR_BANK_BOOTH,
            booth_id: DRAYNOR_BANK_BOOTH_ID,
        },
        keeper_name: "Bob",
        product_id: STEEL_AXE_ID,
        timing: SHOP_BUYOUT_BOB_TIMING,
    })
}

/// Nurmof nonstackable ShopBuyout: selected `Iron pickaxe` (obj 1267) only.
/// Dwarven Mine ↔ Falador East uses [`SHOP_BUYOUT_NURMOF_TIMING`].
pub(crate) fn shop_buyout_nurmof_scenario() -> Scenario {
    shop_buyout_variant(ShopBuyoutVariantPlan {
        name: "shop_buyout_nurmof",
        inject: SHOP_BUYOUT_NURMOF_INJECT,
        stand: NURMOF_STAND,
        booth: BuyoutBooth {
            bank_approach: FALADOR_EAST_BANK,
            booth: FALADOR_EAST_BOOTH,
            booth_id: 2213,
        },
        keeper_name: "Nurmof",
        product_id: IRON_PICKAXE_ID,
        timing: SHOP_BUYOUT_NURMOF_TIMING,
    })
}

/// Magic Store owner stackable ShopBuyout: selected `Blood rune` (obj 565) only.
/// Guild floor-1 shop with Yanille booth seed; pre-Start magic 66 for return
/// legs through the guild door (`magic_guild.rs2`).
pub(crate) fn shop_buyout_magic_scenario() -> Scenario {
    let mut scenario = shop_buyout_variant(ShopBuyoutVariantPlan {
        name: "shop_buyout_magic",
        inject: SHOP_BUYOUT_MAGIC_INJECT,
        stand: MAGIC_STORE_STAND,
        booth: BuyoutBooth {
            bank_approach: YANILLE_BANK_APPROACH,
            booth: YANILLE_BANK_BOOTH,
            booth_id: YANILLE_BANK_BOOTH_ID,
        },
        keeper_name: "Magic Store owner",
        product_id: BLOOD_RUNE_ID,
        timing: SHOP_BUYOUT_DEFAULT_TIMING,
    });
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
    shop_buyout_with_bank(ShopBuyoutPlan {
        name: "shop_buyout_lundail",
        inject: SHOP_BUYOUT_LUNDAIL_INJECT,
        stand: LUNDAIL_STAND,
        bank: ShopBuyoutBankAccess::Npc {
            approach: GUNDAI_BANK_APPROACH,
            banker: "Gundai",
            action: "Talk-to",
            choose: "Cool, I'd like to access my bank account please.",
        },
        keeper_name: "Lundail",
        product_id: FIRE_RUNE_ID,
        timing: SHOP_BUYOUT_LUNDAIL_TIMING,
    })
}

/// Fernahei stackable ShopBuyout: selected `Feather` (obj 314) only.
/// Coin seed through the Shilo `Banker` Talk-to + exact teller choice.
/// Village membership is the native Shilo Village journal acknowledgement
/// before the coin seed; shop↔bank is interior Chebyshev 18.
pub(crate) fn shop_buyout_fernahei_scenario() -> Scenario {
    let mut scenario = shop_buyout_with_bank(ShopBuyoutPlan {
        name: "shop_buyout_fernahei",
        inject: SHOP_BUYOUT_FERNAHEI_INJECT,
        stand: FERNAHEI_STAND,
        bank: ShopBuyoutBankAccess::Npc {
            approach: SHILO_BANK_APPROACH,
            banker: "Banker",
            action: "Talk-to",
            choose: "I'd like to access my bank account, please.",
        },
        keeper_name: "Fernahei",
        product_id: FEATHER_ID,
        timing: SHOP_BUYOUT_FERNAHEI_TIMING,
    });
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
