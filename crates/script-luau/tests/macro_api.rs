//! The macro Luau members through product runs: the world reads, `api.team`,
//! `api.shop.buy`, the walk danger option and `api.inventory.useOnLoc`. Each
//! test drives a real Luau run with a lent frame and checks the logged values
//! or the typed row the call queued.

pub mod support;

use api::identity::RequestId;
use api::script_contract::{AbortReason, Refusal};
use script::acquire::seat::{AcquireSeatArgs, AcquireSeatReceipt};
use script::acquire::AcquireMethod;
use script::interact::InteractReq;
use script::native::request::NativeKind;
use script::native::seat::{SeatResult, SeatTerminal};
use script::native::seat_rows::{SeatPageInput, SeatResultValue, SeatStartArgs};
use script::native::snapshot_source::{
    GroundItemInput, ItemRowInput, NativeFactsInput, ReachViewInput, SceneEntityInput, StatInput,
    TileInput,
};
use script::native::{WalkBit, WalkOptions};
use script::native_shop::{KeeperBuyReceipt, ShopSeatArgs};
use script::surface::{LentOutcome, SurfaceRun};
use script::team::{
    MemberState, MemberView, Primitive, SignalScope, SignalValue, SignalView, TeamOp, TeamSnapshot,
};
use support::{snapshot, spawn, tick, tick_with};

const HERE: TileInput = TileInput {
    x: 3200,
    z: 3200,
    level: 0,
};

fn item(id: i32, name: &'static str, count: i32, slot: i32) -> ItemRowInput<'static> {
    ItemRowInput {
        name: Some(name),
        count,
        id,
        ops: &[],
        noted: false,
        cert: -1,
        component_id: -1,
        slot,
    }
}

fn entity(index: i32, id: i32, name: &'static str, x: i32, z: i32) -> SceneEntityInput<'static> {
    SceneEntityInput {
        index,
        id,
        name: Some(name),
        x,
        z,
        level: 0,
        distance: 0,
        health: 10,
        max_health: 10,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &[],
        reachable: true,
        reachable_adj: true,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 1,
        nx: x,
        nz: z,
        shape: 0,
        angle: 0,
    }
}

fn interactions(run: &dyn SurfaceRun) -> Vec<InteractReq> {
    let batches = run.drain_seat_batches();
    assert_eq!(batches.len(), 1, "one seat batch");
    batches[0]
        .batch
        .reqs
        .iter()
        .filter(|row| !matches!(&row.request, InteractReq::LoopSettled))
        .map(|row| row.request.clone())
        .collect()
}

fn refusals(run: &mut dyn SurfaceRun, source_calls: usize) -> Vec<String> {
    let logs = run.drain_logs();
    assert_eq!(logs.len(), source_calls, "one pcall per case: {logs:?}");
    for line in &logs {
        assert!(
            line.starts_with("false\t"),
            "expected a refusal, got {line:?}"
        );
    }
    logs
}

fn assert_all_contain(logs: &[String], expected: &[&str]) {
    for (line, text) in logs.iter().zip(expected) {
        assert!(line.contains(text), "expected {text:?} in {line:?}");
    }
}

#[test]
fn stat_inventory_equipment_and_bank_reads_follow_the_lent_rows() {
    let stats = [
        StatInput {
            index: 3,
            name: "hitpoints",
            xp: 1_154,
            base: 10,
            effective: 7,
        },
        StatInput {
            index: 5,
            name: "prayer",
            xp: 0,
            base: 1,
            effective: 1,
        },
    ];
    let mut noted_shark = item(386, "Shark", 7, 3);
    noted_shark.noted = true;
    let inv = [
        item(385, "Shark", 1, 0),
        item(385, "Shark", 1, 1),
        item(995, "Coins", 5000, 2),
        noted_shark,
        item(0, "Ghost", 1, -1),
    ];
    let equipment = [item(1432, "Rune mace", 1, 3)];
    let bank = [item(385, "Shark", 100, 0)];
    let mut run = spawn(
        r#"
        return { tick = function(api)
            local hp = api.stat("HITPOINTS")
            api.log("stat", hp.level, hp.base, hp.xp, tostring(api.stat("nothing")))
            local parts = {}
            for _, row in ipairs(api.inventory.items()) do
                table.insert(parts, row.id .. ":" .. row.name .. ":" .. row.count .. ":" .. row.slot)
            end
            api.log("inv", table.concat(parts, ","))
            api.log("count", api.inventory.count("Shark"), api.inventory.count(385),
                api.inventory.count(386), api.inventory.count("Coins"), api.inventory.count(1),
                api.inventory.free())
            local worn = api.equipment.items()
            api.log("worn", #worn, worn[1].name, api.equipment.count("Rune mace"),
                api.equipment.count(1432), api.equipment.count("Shark"))
            api.log("bank", tostring(api.bank.count("Shark")), tostring(api.bank.count(385)))
        end }
        "#,
    );
    let mut closed = snapshot(1);
    closed.stats = &stats;
    closed.inv = &inv;
    closed.equipment = &equipment;
    closed.bank = &bank;
    assert_eq!(tick(&mut *run, &closed), LentOutcome::Accepted);
    assert_eq!(
        run.drain_logs(),
        [
            "stat\t7\t10\t1154\tnil",
            "inv\t385:Shark:1:0,385:Shark:1:1,995:Coins:5000:2,386:Shark:7:3",
            "count\t2\t2\t7\t5000\t0\t24",
            "worn\t1\tRune mace\t1\t1\t0",
            "bank\tnil\tnil",
        ]
    );

    let mut open = snapshot(2);
    open.stats = &stats;
    open.inv = &inv;
    open.equipment = &equipment;
    open.bank = &bank;
    open.bank_open = true;
    open.bank_loaded = true;
    assert_eq!(tick(&mut *run, &open), LentOutcome::Accepted);
    assert_eq!(
        run.drain_logs().last().map(String::as_str),
        Some("bank\t100\t100")
    );
}

#[test]
fn entity_reads_rank_nearest_first_bound_at_64_and_use_the_server_tile() {
    let mut npcs: Vec<SceneEntityInput<'static>> = (0..70)
        .map(|i| {
            let name = if i % 2 == 0 { "Cow" } else { "Chicken" };
            entity(
                100 + i,
                if i % 2 == 0 { 81 } else { 41 },
                name,
                3201 + i,
                3200,
            )
        })
        .collect();
    let mut queen = entity(7, 1158, "Kalphite Queen", 3205, 3205);
    queen.size = 5;
    queen.nx = 3203;
    queen.nz = 3203;
    queen.health = 255;
    queen.max_health = 255;
    queen.in_combat = true;
    npcs.push(queen);
    let mut upstairs = entity(1, 81, "Cow", 3200, 3201);
    upstairs.level = 1;
    npcs.push(upstairs);
    let locs = [
        entity(3827, 3827, "Tunnel entrance", 3210, 3200),
        entity(1276, 1276, "Tree", 3202, 3200),
    ];
    let ground = [
        GroundItemInput::new(entity(995, 995, "Coins", 3204, 3200), 120),
        GroundItemInput::new(entity(526, 526, "Bones", 3201, 3200), 1),
    ];
    let mut run = spawn(
        r#"
        local function names(rows)
            local parts = {}
            for _, row in ipairs(rows) do table.insert(parts, row.name) end
            return table.concat(parts, ",")
        end
        return { tick = function(api)
            local all = api.npcs()
            api.log("all", #all, all[1].name, all[2].name, all[3].name, all[3].tile.x, all[3].tile.z)
            local queen = api.npcs({ name = "kalphite queen" })
            api.log("queen", #queen, queen[1].index, queen[1].id, queen[1].tile.x, queen[1].tile.z,
                queen[1].tile.level, queen[1].hp, queen[1].maxHp, tostring(queen[1].inCombat))
            local near = api.npcs({ name = "Cow", id = 81, radius = 5 })
            api.log("near", #near, near[1].tile.x, near[2].tile.x, near[3].tile.x)
            api.log("none", #api.npcs({ radius = 0 }), #api.npcs({ name = "Dragon" }))
            api.log("locs", names(api.locs()), names(api.locs({ id = 3827 })), #api.locs({ radius = 1 }))
            local stacks = api.ground()
            api.log("ground", stacks[1].name, stacks[1].count, stacks[2].name, stacks[2].count,
                stacks[2].tile.x, #api.ground({ name = "coins" }))
        end }
        "#,
    );
    let mut input = snapshot(1);
    input.here = Some(HERE);
    input.npcs = &npcs;
    input.locs = &locs;
    input.ground = &ground;
    assert_eq!(tick(&mut *run, &input), LentOutcome::Accepted);
    assert_eq!(
        run.drain_logs(),
        [
            "all\t64\tCow\tChicken\tKalphite Queen\t3203\t3203",
            "queen\t1\t7\t1158\t3203\t3203\t0\t255\t255\ttrue",
            "near\t3\t3201\t3203\t3205",
            "none\t0\t0",
            "locs\tTree,Tunnel entrance\tTunnel entrance\t0",
            "ground\tBones\t1\tCoins\t120\t3204\t1",
        ]
    );

    let mut blind = spawn(
        "return { tick = function(api) api.log(#api.npcs(), #api.locs(), #api.ground()) end }",
    );
    let mut elsewhere = snapshot(1);
    elsewhere.npcs = &npcs;
    elsewhere.locs = &locs;
    elsewhere.ground = &ground;
    assert_eq!(tick(&mut *blind, &elsewhere), LentOutcome::Accepted);
    assert_eq!(
        blind.drain_logs(),
        ["0\t0\t0"],
        "no player tile: nothing to rank"
    );
}

#[test]
fn walkable_reads_the_posted_scene_and_defaults_to_the_players_level() {
    let words = {
        let mut words = [0_u32; 1];
        words[0] |= 1 << (4 + 2);
        words[0] |= 1 << (3 * 4 + 3);
        words
    };
    let mut reach = ReachViewInput::UNAVAILABLE;
    reach.available = true;
    reach.base_x = 3200;
    reach.base_z = 3200;
    reach.level = 0;
    reach.width = 4;
    reach.height = 4;
    reach.walkable = &words;
    let mut run = spawn(
        r#"
        return { tick = function(api)
            api.log(tostring(api.walkable(3201, 3202)), tostring(api.walkable(3203, 3203, 0)),
                tostring(api.walkable(3200, 3200)), tostring(api.walkable(3201, 3202, 1)),
                tostring(api.walkable(3300, 3300)), tostring(api.walkable(3199, 3202)),
                tostring(api.walkable(-2147483648, 3202)), tostring(api.walkable(3201, -2147483648)))
        end }
        "#,
    );
    let mut input = snapshot(1);
    input.here = Some(HERE);
    input.reach = reach;
    assert_eq!(tick(&mut *run, &input), LentOutcome::Accepted);
    assert_eq!(
        run.drain_logs(),
        ["true\ttrue\tfalse\tfalse\tfalse\tfalse\tfalse\tfalse"],
        "only the two marked tiles of the posted level are walkable; extreme tiles do not overflow"
    );
}

#[test]
fn world_reads_refuse_strings_for_numbers_and_unknown_keys() {
    let mut run = spawn(
        r#"
        return { tick = function(api)
            api.log(pcall(api.walkable, "3200", 3200))
            api.log(pcall(api.walkable, 3200, 3200, "0"))
            api.log(pcall(api.npcs, { radius = "5" }))
            api.log(pcall(api.npcs, { id = 1.5 }))
            api.log(pcall(api.locs, { bogus = 1 }))
            api.log(pcall(api.ground, 7))
            api.log(pcall(api.stat, 5))
            api.log(pcall(api.inventory.count, {}))
            api.log(pcall(api.inventory.count, -1))
            api.log(pcall(api.bank.count, true))
            api.log(pcall(api.equipment.count))
        end }
        "#,
    );
    assert_eq!(tick(&mut *run, &snapshot(1)), LentOutcome::Accepted);
    let logs = refusals(&mut *run, 11);
    assert_all_contain(
        &logs,
        &[
            "x must be a 32-bit integer",
            "level must be a 32-bit integer",
            "radius must be an integer from 0",
            "id must be an integer from 0",
            "invalid-settings: unknown filter key `bogus`",
            "filter must be a table or nil",
            "skill must be a string",
            "item must be an item name or id",
            "item must be an integer from 0",
            "item must be an item name or id",
            "item must be an item name or id",
        ],
    );
}

fn team_snapshot() -> TeamSnapshot {
    let member = |name: &str, state| MemberView {
        name: name.to_owned(),
        state,
    };
    TeamSnapshot {
        role: 2,
        leader: Some(1),
        members: vec![
            member("alice", MemberState::Active),
            member("bob", MemberState::Active),
            member("carol", MemberState::Suspended),
        ],
        signals: vec![
            SignalView {
                kind: "phase".to_owned(),
                owner: Some(2),
                latched: false,
                value: SignalValue::Str("prep".to_owned()),
            },
            SignalView {
                kind: "pos".to_owned(),
                owner: Some(1),
                latched: false,
                value: SignalValue::Record(vec![
                    ("x".to_owned(), Primitive::Number(7.0)),
                    ("ok".to_owned(), Primitive::Bool(true)),
                    ("tag".to_owned(), Primitive::Str("a".to_owned())),
                ]),
            },
            SignalView {
                kind: "finish".to_owned(),
                owner: None,
                latched: true,
                value: SignalValue::Bool(true),
            },
        ],
    }
}

#[test]
fn team_writes_queue_validated_rows_and_join_reports_the_role() {
    let mut run = spawn(
        r#"
        local done = false
        return { tick = function(api)
            if done then return end
            done = true
            local seat = api.team.join({ "Bob", "alice", " ALICE ", "carol" })
            api.log("join", seat.role, seat.size, tostring(api.team.state()))
            api.team.signal("phase", "prep")
            api.team.signal("finish", true, { scope = "team", latch = true })
            api.team.signal("pos", { x = 1, z = 2, ok = true, tag = "a" })
            api.team.signal("phase", nil)
            api.team.lead()
            api.team.leave()
        end }
        "#,
    );
    let mut input = snapshot(1);
    input.my_name = Some("Bob");
    assert_eq!(tick(&mut *run, &input), LentOutcome::Accepted);
    assert_eq!(run.drain_logs(), ["join\t2\t3\tnil"]);
    let rows = interactions(&*run);
    assert_eq!(rows.len(), 7, "{rows:?}");
    assert_eq!(
        rows[0],
        InteractReq::Team(TeamOp::Join {
            roster: vec!["alice".into(), "bob".into(), "carol".into()]
        })
    );
    assert_eq!(
        rows[1],
        InteractReq::Team(TeamOp::Signal {
            kind: "phase".into(),
            value: SignalValue::Str("prep".into()),
            scope: SignalScope::Member,
            latch: false,
        })
    );
    assert_eq!(
        rows[2],
        InteractReq::Team(TeamOp::Signal {
            kind: "finish".into(),
            value: SignalValue::Bool(true),
            scope: SignalScope::Team,
            latch: true,
        })
    );
    let InteractReq::Team(TeamOp::Signal {
        value: SignalValue::Record(fields),
        ..
    }) = &rows[3]
    else {
        panic!("a record signal: {:?}", rows[3]);
    };
    let mut fields = fields.clone();
    fields.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        fields,
        [
            ("ok".to_owned(), Primitive::Bool(true)),
            ("tag".to_owned(), Primitive::Str("a".to_owned())),
            ("x".to_owned(), Primitive::Number(1.0)),
            ("z".to_owned(), Primitive::Number(2.0)),
        ]
    );
    assert!(matches!(
        &rows[4],
        InteractReq::Team(TeamOp::Signal {
            value: SignalValue::Nil,
            ..
        })
    ));
    assert_eq!(rows[5], InteractReq::Team(TeamOp::Lead));
    assert_eq!(rows[6], InteractReq::Team(TeamOp::Leave));
}

#[test]
fn team_names_fold_underscores_and_spaces_to_one_account() {
    let mut run = spawn(
        r#"
        return { tick = function(api)
            local seat = api.team.join({ "kq_1", "Bob" })
            api.log("join", seat.role, seat.size)
        end }
        "#,
    );
    let mut input = snapshot(1);
    input.my_name = Some("Kq 1");
    assert_eq!(tick(&mut *run, &input), LentOutcome::Accepted);
    assert_eq!(run.drain_logs(), ["join\t2\t2"]);
    assert_eq!(
        interactions(&*run),
        [InteractReq::Team(TeamOp::Join {
            roster: vec!["bob".into(), "kq 1".into()]
        })],
        "the roster key spells the account the way the host does"
    );
}

#[test]
fn team_state_and_get_project_the_lent_snapshot() {
    let team = team_snapshot();
    let mut run = spawn(
        r#"
        return { tick = function(api)
            local state = api.team.state()
            if state == nil then api.log("solo", tostring(api.team.get("phase"))) return end
            local parts = {}
            for _, member in ipairs(state.members) do
                table.insert(parts, member.role .. ":" .. member.name .. ":" .. member.state)
            end
            api.log("state", state.role, state.size, state.leader, tostring(state.isLeader),
                table.concat(parts, ","))
            local pos = api.team.get("pos", 1)
            api.log("get", api.team.get("phase"), tostring(api.team.get("phase", 1)),
                pos.x, tostring(pos.ok), pos.tag, tostring(api.team.get("finish", "team")),
                tostring(api.team.get("finish")), tostring(api.team.get("phase", 4)))
        end }
        "#,
    );
    assert_eq!(tick(&mut *run, &snapshot(1)), LentOutcome::Accepted);
    assert_eq!(run.drain_logs(), ["solo\tnil"]);
    let facts = NativeFactsInput {
        team: Some(&team),
        ..Default::default()
    };
    assert_eq!(
        tick_with(&mut *run, &snapshot(2), facts),
        LentOutcome::Accepted
    );
    assert_eq!(
        run.drain_logs(),
        [
            "state\t2\t3\t1\tfalse\t1:alice:active,2:bob:active,3:carol:suspended",
            "get\tprep\tnil\t7\ttrue\ta\ttrue\tnil\tnil",
        ]
    );
}

#[test]
fn team_calls_refuse_bad_rosters_signals_and_roles() {
    let nine = (1..=9)
        .map(|n| format!("\"p{n}\""))
        .collect::<Vec<_>>()
        .join(",");
    let long = "x".repeat(65);
    let source = format!(
        r#"
        return {{ tick = function(api)
            api.log(pcall(api.team.join, {{ "alice", "carol" }}))
            api.log(pcall(api.team.join, {{ {nine}, "bob" }}))
            api.log(pcall(api.team.join, "bob"))
            api.log(pcall(api.team.join, {{ "bob", 5 }}))
            api.log(pcall(api.team.signal, "", 1))
            api.log(pcall(api.team.signal, "k", "{long}"))
            api.log(pcall(api.team.signal, "k", {{ a=1, b=2, c=3, d=4, e=5, f=6, g=7, h=8, i=9 }}))
            api.log(pcall(api.team.signal, "k", {{ 1, 2 }}))
            api.log(pcall(api.team.signal, "k", {{ a = {{}} }}))
            api.log(pcall(api.team.signal, "k", 0 / 0))
            api.log(pcall(api.team.signal, "k", print))
            api.log(pcall(api.team.signal, "k", 1, {{ latch = true }}))
            api.log(pcall(api.team.signal, "k", 1, {{ scope = "all" }}))
            api.log(pcall(api.team.signal, "k", 1, {{ latch = 1 }}))
            api.log(pcall(api.team.signal, "k", 1, {{ colour = 1 }}))
            api.log(pcall(api.team.get, "k", "2"))
            api.log(pcall(api.team.get, "k", 0))
            api.log(pcall(api.team.get, "k", 256))
            api.log(pcall(api.team.get, "k", 9))
        end }}
        "#
    );
    let mut run = spawn(&source);
    let mut input = snapshot(1);
    input.my_name = Some("Bob");
    assert_eq!(tick(&mut *run, &input), LentOutcome::Accepted);
    let logs = refusals(&mut *run, 19);
    assert_all_contain(
        &logs,
        &[
            "account is not in the team roster",
            "team roster has more than 8 members",
            "roster must be a list of account names",
            "roster must be a string",
            "signal kind is empty or longer than 32 characters",
            "signal value is out of bounds",
            "a record of at most 8 fields",
            "a record with string keys",
            "nil, a boolean, a number, a string or a flat record",
            "signal value is out of bounds",
            "nil, a boolean, a number, a string or a flat record",
            "only team signals can latch",
            "scope must be \"member\" or \"team\"",
            "latch must be a boolean or nil",
            "invalid-settings: unknown options key `colour`",
            "role must be a role number or \"team\"",
            "role must be a role number from 1 to 8",
            "role must be a role number from 1 to 8",
            "role must be a role number from 1 to 8",
        ],
    );
    assert!(
        run.drain_seat_batches().iter().all(|batch| batch
            .batch
            .reqs
            .iter()
            .all(|row| !matches!(row.request, InteractReq::Team(_)))),
        "a refused call queues no team row"
    );
}

fn buy_id(run: &dyn SurfaceRun) -> (RequestId, SeatStartArgs) {
    let batches = run.drain_seat_batches();
    assert_eq!(batches.len(), 1, "one seat batch");
    assert_eq!(batches[0].batch.starts.len(), 1, "one typed start");
    let start = &batches[0].batch.starts[0];
    assert_eq!(start.kind, NativeKind::Shop);
    (start.id, start.args.clone())
}

fn finish(run: &mut dyn SurfaceRun, id: RequestId, outcome: SeatTerminal, value: Option<&[u8]>) {
    let results = [SeatResult {
        id,
        seq: 1,
        outcome,
        prior_parent: None,
        session: None,
        authority_revoked: false,
    }];
    let values = value.map(|value| [SeatResultValue { id, value }]);
    let mut page = SeatPageInput::new(&[], &results, &[], 0).expect("seat page");
    if let Some(values) = &values {
        page = page.with_result_values(values).expect("result values");
    }
    let facts = NativeFactsInput {
        seat_page: Some(page),
        ..Default::default()
    };
    assert_eq!(tick_with(run, &snapshot(2), facts), LentOutcome::Accepted);
}

const BUY: &str = r#"
    local started = false
    return { tick = function(api)
        if started then return end
        started = true
        local receipt = api.shop.buy({ keeper = "Shantay", item = "Shantay pass", quantity = 2 })
        api.log("buy", receipt.bought, receipt.held, tostring(receipt.refusal))
    end }
"#;

#[test]
fn shop_buy_starts_the_keeper_seat_and_resumes_with_its_receipt() {
    let receipts = [
        (
            SeatTerminal::Done,
            Some(KeeperBuyReceipt {
                bought: 1,
                held: 3,
                refusal: Some("coins".to_owned()),
            }),
            "buy\t1\t3\tcoins",
        ),
        (
            SeatTerminal::Done,
            Some(KeeperBuyReceipt {
                bought: 2,
                held: 2,
                refusal: None,
            }),
            "buy\t2\t2\tnil",
        ),
        (SeatTerminal::Failed, None, "buy\t0\t0\tfailed"),
        (
            SeatTerminal::Aborted(AbortReason::UserInput),
            None,
            "buy\t0\t0\taborted: user-input",
        ),
        (
            SeatTerminal::Refused(Refusal::Busy),
            None,
            "buy\t0\t0\trefused: Busy",
        ),
    ];
    for (outcome, receipt, expected) in receipts {
        let mut run = spawn(BUY);
        assert_eq!(tick(&mut *run, &snapshot(1)), LentOutcome::Accepted);
        let (id, args) = buy_id(&*run);
        assert_eq!(
            args,
            SeatStartArgs::Shop(ShopSeatArgs::BuyFromKeeper {
                keeper: "Shantay".to_owned(),
                item_name: "Shantay pass".to_owned(),
                quantity: 2,
            })
        );
        assert!(run.drain_logs().is_empty(), "the call waits for the seat");
        let encoded = receipt
            .map(|receipt| script::channel::encode(&serde_json::json!(receipt)).expect("receipt"));
        finish(&mut *run, id, outcome, encoded.as_deref());
        assert_eq!(run.drain_logs(), [expected]);
    }
}

#[test]
fn shop_buy_refuses_bad_requests_before_it_starts_a_seat() {
    let mut run = spawn(
        r#"
        return { tick = function(api)
            api.log(pcall(api.shop.buy, { keeper = "a", item = "b", quantity = "2" }))
            api.log(pcall(api.shop.buy, { keeper = "a", item = "b", quantity = 0 }))
            api.log(pcall(api.shop.buy, { keeper = "", item = "b", quantity = 1 }))
            api.log(pcall(api.shop.buy, { keeper = "a", item = "b" }))
            api.log(pcall(api.shop.buy, { keeper = "a", item = "b", quantity = 1, extra = 1 }))
            api.log(pcall(api.shop.buy, "Shantay"))
        end }
        "#,
    );
    assert_eq!(tick(&mut *run, &snapshot(1)), LentOutcome::Accepted);
    let logs = refusals(&mut *run, 6);
    assert_all_contain(
        &logs,
        &[
            "quantity must be an integer from 0",
            "a keeper name, an item name and a quantity from 1",
            "a keeper name, an item name and a quantity from 1",
            "quantity must be an integer from 0",
            "invalid-settings: unknown request key `extra`",
            "request must be a table",
        ],
    );
    assert!(run
        .drain_seat_batches()
        .iter()
        .all(|batch| batch.batch.starts.is_empty()));
}

fn queued_walk(run: &dyn SurfaceRun) -> InteractReq {
    let batches = run.drain_seat_batches();
    let walks = batches
        .iter()
        .flat_map(|batch| batch.batch.reqs.iter())
        .filter(|row| {
            matches!(
                row.request,
                InteractReq::Walk { .. } | InteractReq::WalkNear { .. }
            )
        })
        .map(|row| row.request.clone())
        .collect::<Vec<_>>();
    assert_eq!(walks.len(), 1, "one walk row: {batches:?}");
    walks[0].clone()
}

#[test]
fn walk_forwards_the_danger_option_and_defaults_it_off() {
    for (call, danger, near) in [
        (
            "api.walk.to(3200, 3201, 0, { allowDangerZones = true })",
            true,
            false,
        ),
        (
            "api.walk.to(3200, 3201, 0, { allow_teleports = true })",
            false,
            false,
        ),
        ("api.walk.to(3200, 3201, 0)", false, false),
        (
            "api.walk.near(3200, 3201, 0, 2, { allowDangerZones = true, allow_wilderness = true })",
            true,
            true,
        ),
        (
            "api.walk.near(3200, 3201, 0, 2, { allowDangerZones = false })",
            false,
            true,
        ),
    ] {
        let mut run = spawn(&format!("return {{ tick = function(api) {call} end }}"));
        assert_eq!(tick(&mut *run, &snapshot(1)), LentOutcome::Accepted);
        match queued_walk(&*run) {
            InteractReq::Walk {
                allow_danger_zones, ..
            } if !near => assert_eq!(allow_danger_zones, danger, "{call}"),
            InteractReq::WalkNear {
                allow_danger_zones,
                radius: 2,
                ..
            } if near => assert_eq!(allow_danger_zones, danger, "{call}"),
            other => panic!("{call} queued {other:?}"),
        }
    }
    let mut run = spawn(
        "return { tick = function(api) api.log(pcall(api.walk.to, 1, 2, 0, { allowDangerZones = 1 })) end }",
    );
    assert_eq!(tick(&mut *run, &snapshot(1)), LentOutcome::Accepted);
    assert_all_contain(
        &refusals(&mut *run, 1),
        &["allowDangerZones must be a boolean or nil"],
    );
    let mut run = spawn(
        "return { tick = function(api) api.log(pcall(api.walk.to, 1, 2, 0, { allow_danger_zones = true })) end }",
    );
    assert_eq!(tick(&mut *run, &snapshot(1)), LentOutcome::Accepted);
    assert_all_contain(
        &refusals(&mut *run, 1),
        &["invalid-settings: unknown options key `allow_danger_zones`"],
    );
}

#[test]
fn use_on_loc_queues_the_loc_row_by_tile_id_or_nearest_match() {
    let inv = [item(954, "Rope", 1, 5), item(385, "Shark", 1, 6)];
    let locs = [
        entity(3827, 3827, "Tunnel entrance", 3226, 3108),
        entity(3827, 3827, "Tunnel entrance", 3210, 3200),
        entity(1276, 1276, "Tree", 3201, 3200),
    ];
    let mut input = snapshot(1);
    input.here = Some(HERE);
    input.inv = &inv;
    input.locs = &locs;
    let mut run = spawn(
        r#"
        return { tick = function(api)
            api.inventory.useOnLoc("Rope", "Tunnel entrance", { x = 3226, z = 3108 })
            api.inventory.useOnLoc(954, 3827, { x = 3226, z = 3108, level = 0 })
            api.inventory.useOnLoc("Rope", "Tunnel entrance")
        end }
        "#,
    );
    assert_eq!(tick(&mut *run, &input), LentOutcome::Accepted);
    let use_on = |target_name: Option<&str>, x, z, target_item_id| InteractReq::UseOn {
        name: "Rope".to_owned(),
        kind: "loc".to_owned(),
        target_name: target_name.map(str::to_owned),
        x,
        z,
        level: 0,
        index: None,
        source_item_id: Some(954),
        source_item_slot: Some(5),
        target_item_id,
        target_item_slot: None,
    };
    assert_eq!(
        interactions(&*run),
        [
            use_on(Some("Tunnel entrance"), 3226, 3108, None),
            use_on(None, 3226, 3108, Some(3827)),
            use_on(Some("Tunnel entrance"), 3210, 3200, Some(3827)),
        ]
    );

    let mut refused = spawn(
        r#"
        return { tick = function(api)
            api.log(pcall(api.inventory.useOnLoc, "Rope", "Altar"))
            api.log(pcall(api.inventory.useOnLoc, "Plank", "Tree"))
            api.log(pcall(api.inventory.useOnLoc, 1, "Tree"))
            api.log(pcall(api.inventory.useOnLoc, "Rope", "Tree", { x = "1", z = 2 }))
            api.log(pcall(api.inventory.useOnLoc, "Rope", "Tree", { x = 1, z = 2, y = 3 }))
            api.log(pcall(api.inventory.useOnLoc, "Rope", {}))
            api.log(pcall(api.inventory.useOnLoc, "Rope", "Tree", 5))
        end }
        "#,
    );
    assert_eq!(tick(&mut *refused, &input), LentOutcome::Accepted);
    let logs = refusals(&mut *refused, 7);
    assert_all_contain(
        &logs,
        &[
            "loc must be a loc in the scene",
            "item must be a known display name in the posted rows",
            "item must be an item id in the posted rows",
            "x must be a 32-bit integer",
            "invalid-settings: unknown tile key `y`",
            "loc must be a loc name or id",
            "tile must be a tile table or nil",
        ],
    );
}

#[test]
fn acquire_and_can_acquire_start_acquire_seat_and_decode_receipts() {
    let mut run = spawn(
        r#"
        return { tick = function(api)
            local r = api.acquire("iron_bar", 2, {
                method = "ground",
                allow_wilderness = true,
                allow_teleports = false,
                allow_bank_fetch = true,
            })
            api.log("acq", r.status, tostring(r.ok), tostring(r.complete), tostring(r.held), tostring(r.steps))
        end }
        "#,
    );
    assert_eq!(tick(&mut *run, &snapshot(1)), LentOutcome::Accepted);
    let batches = run.drain_seat_batches();
    let starts: Vec<_> = batches
        .iter()
        .flat_map(|batch| batch.batch.starts.iter())
        .collect();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0].kind, NativeKind::Acquire);
    assert_eq!(
        starts[0].args,
        SeatStartArgs::Acquire(AcquireSeatArgs {
            item: "iron_bar".to_owned(),
            qty: 2,
            method: AcquireMethod::Ground,
            walk: WalkOptions {
                allow_wilderness: WalkBit::Allow,
                allow_teleports: WalkBit::Forbid,
                allow_bank_fetch: WalkBit::Allow,
                ..WalkOptions::default()
            },
            dry_run: false,
        })
    );
    let id = starts[0].id;
    let receipt = AcquireSeatReceipt {
        ok: true,
        complete: true,
        status: "done".to_owned(),
        held: 2,
        bought: 0,
        deposited: 0,
        steps: 1,
        coins: 0,
        trips: 1,
        reason: None,
    };
    let encoded = script::channel::encode(&serde_json::json!(receipt)).expect("receipt");
    finish(&mut *run, id, SeatTerminal::Done, Some(&encoded));
    assert_eq!(run.drain_logs(), ["acq\tdone\ttrue\ttrue\t2\t1"]);

    let mut dry = spawn(
        r#"
        return { tick = function(api)
            local r = api.can_acquire("iron_bar", nil, { allow_wilderness = false })
            api.log("dry", r.status, tostring(r.ok), tostring(r.reason))
        end }
        "#,
    );
    assert_eq!(tick(&mut *dry, &snapshot(1)), LentOutcome::Accepted);
    let batches = dry.drain_seat_batches();
    let start = batches
        .iter()
        .flat_map(|batch| batch.batch.starts.iter())
        .next()
        .expect("one acquire start");
    assert_eq!(
        start.args,
        SeatStartArgs::Acquire(AcquireSeatArgs {
            item: "iron_bar".to_owned(),
            qty: 1,
            method: AcquireMethod::Auto,
            walk: WalkOptions {
                allow_wilderness: WalkBit::Forbid,
                ..WalkOptions::default()
            },
            dry_run: true,
        })
    );
    let blocked = AcquireSeatReceipt::refused("wilderness_disabled");
    let encoded = script::channel::encode(&serde_json::json!(blocked)).expect("blocked receipt");
    finish(&mut *dry, start.id, SeatTerminal::Done, Some(&encoded));
    assert_eq!(
        dry.drain_logs(),
        ["dry\tblocked\tfalse\twilderness_disabled"]
    );
}

#[test]
fn acquire_refuses_bad_arguments_before_starting_a_seat() {
    let mut run = spawn(
        r#"
        return { tick = function(api)
            api.log(pcall(api.acquire, "", 1))
            api.log(pcall(api.acquire, "iron_bar", 0))
            api.log(pcall(api.acquire, "iron_bar", 1, { method = "teleport" }))
            api.log(pcall(api.acquire, "iron_bar", 1, { allow_wilderness = "yes" }))
            api.log(pcall(api.acquire, "iron_bar", 1, { bogus = true }))
            api.log(pcall(api.can_acquire, "iron_bar", 1, 42))
        end }
        "#,
    );
    assert_eq!(tick(&mut *run, &snapshot(1)), LentOutcome::Accepted);
    let logs = refusals(&mut *run, 6);
    assert_all_contain(
        &logs,
        &[
            "an item name and quantity >= 1",
            "an item name and quantity >= 1",
            "auto, bank, shop, ground, gather, or craft",
            "allow_wilderness must be a boolean",
            "invalid-settings: unknown opts key `bogus`",
            "opts must be a table",
        ],
    );
    assert!(run
        .drain_seat_batches()
        .iter()
        .all(|batch| batch.batch.starts.is_empty()));
}
