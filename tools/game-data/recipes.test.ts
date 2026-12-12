import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { extractRecipesFacts, RECIPES_SCHEMA } from './extractors/recipes.ts';

assert.equal(RECIPES_SCHEMA, 1);

// A content tree without the scripts the extractor anchors on refuses generation instead of writing an empty family.
const empty = fs.mkdtempSync(path.join(os.tmpdir(), 'recipes-'));
try {
    assert.throws(() => extractRecipesFacts(empty), /required (file|directory) missing/);
} finally {
    fs.rmSync(empty, { recursive: true, force: true });
}

// Content truths are checked against the selected content tree when the lab supplies one. Nothing here is a fixture:
// each claim is a property the generated rows must keep for the acquisition planner to be right.
const content = process.env.GAME_DATA_289_CONTENT;
if (content) {
    const facts = extractRecipesFacts(content);
    const objPack = new Map<string, number>();
    for (const line of fs.readFileSync(path.join(content, 'pack/obj.pack'), 'utf8').split(/\r?\n/)) {
        const eq = line.indexOf('=');
        if (eq > 0) objPack.set(line.slice(eq + 1), Number(line.slice(0, eq)));
    }
    const id = (alias: string) => {
        const found = objPack.get(alias);
        assert.ok(found !== undefined, alias);
        return found;
    };
    const recipe = (key: string) => {
        const found = facts.recipes.find((row) => row.id === key);
        assert.ok(found, key);
        return found;
    };

    // Two nails per steel bar in this revision, worked with a hammer.
    const nails = recipe('smith:nails');
    assert.deepEqual(nails.inputs, [[id('steel_bar'), 1]]);
    assert.deepEqual(nails.outputs, [[id('nails'), 2]]);
    assert.deepEqual(nails.tools, [id('hammer')]);

    // The strung and unstrung bows are different items that share a display name.
    assert.notEqual(id('unstrung_yew_shortbow'), id('yew_shortbow'));
    assert.deepEqual(recipe('fletch:yew_shortbow:string').inputs, [[id('unstrung_yew_shortbow'), 1], [id('bow_string'), 1]]);
    assert.equal(recipe('fletch:yew_shortbow:string').members, true);

    // Iron refines half the time with no stat involved; steel never fails; cooking can burn.
    assert.deepEqual(recipe('smelt:iron_bar').chance, [1, 2]);
    assert.equal(recipe('smelt:steel_bar').chance, null);
    assert.deepEqual(recipe('smelt:steel_bar').inputs, [[id('iron_ore'), 1], [id('coal'), 2]]);
    assert.equal(recipe('cook:trout:raw_trout').stat_roll, true);

    // A mixed water container hands its empty back; dough returns the pot too.
    assert.deepEqual(recipe('craft:softclay:jug_water').returns, [[id('jug_empty'), 1]]);
    assert.ok(recipe('combine:bread_dough:bucket_water').returns.some(([item]) => item === id('pot_empty')));

    // Quest gates the scripts put on a whole recipe: Death Plateau claws, Tourist Trap dart tips, the Tai Bwo Wannai Trio karambwan.
    assert.equal(recipe('smith:rune_claws').quest, 'death');
    assert.equal(recipe('smith:bronze_dart_tip').quest, 'desertrescue');
    assert.equal(recipe('cook:tbwt_cooked_karambwan:tbwt_raw_karambwan').quest, 'tbwt');
    assert.equal(recipe('smith:nails').quest, null);

    // Cooking rows that are not a way to get an item are skipped: no-op self-loops and the spoilt gnome dishes.
    for (const row of facts.recipes.filter((r) => r.kind === 'cook')) {
        assert.ok(!row.id.includes(':spoilt_'), row.id);
        assert.ok(!row.inputs.some(([item]) => row.outputs.some(([out]) => out === item)), `${row.id} turns food into itself`);
    }
    // The gnome mould stays in the half-baked dish, and paste that cannot burn never rolls a stat.
    for (const half of ['half_baked_batta:raw_batta', 'half_baked_bowl:raw_gnomebowl', 'half_baked_crunchy:raw_crunchies']) {
        assert.deepEqual(recipe(`cook:${half}`).returns, [], half);
    }
    assert.equal(recipe('cook:swamppaste:rawswamppaste').stat_roll, false);

    // Leather thread is used up, one reel in five garments, not kept as a tool.
    const gloves = recipe('craft:leather_gloves');
    assert.deepEqual(gloves.tools, [id('needle')]);
    assert.deepEqual(gloves.upkeep, [[id('thread'), 5]]);

    // The dough interface refuses a full pack before it deletes the flour.
    assert.equal(recipe('combine:bread_dough:bucket_water').needs_free_slot, true);
    assert.equal(recipe('smith:nails').needs_free_slot, false);

    // Free-world reach comes from free2play.csv placements: Wydin's store and the Lumbridge cows are in it, the Ardougne bakery and flax are not.
    const shop = (inv: string) => {
        const found = facts.shops.find((row) => row.inv === inv);
        assert.ok(found, inv);
        return found;
    };
    const harvest = (key: string) => {
        const found = facts.harvests.find((row) => row.id === key);
        assert.ok(found, key);
        return found;
    };
    assert.equal(shop('wydinstore').free, true);
    assert.equal(shop('adventurershop').free, false);
    assert.equal(harvest('npc:bucket_milk').free, true);
    assert.equal(harvest('pick:flax').free, false);
    assert.ok(facts.free_zones.length > 0);
    assert.deepEqual(facts.free_zones, [...facts.free_zones].sort((a, b) => a - b));
    assert.equal(new Set(facts.free_zones).size, facts.free_zones.length);

    // Every row is addressable by a unique id and sorted, so the Rust decoder can refuse disorder.
    const ids = facts.recipes.map((row) => row.id);
    assert.deepEqual(ids, [...ids].sort());
    assert.equal(new Set(ids).size, ids.length);
    const shops = facts.shops.map((row) => row.inv);
    assert.deepEqual(shops, [...shops].sort());
    assert.ok(facts.harvests.some((row) => row.id === 'npc:wool' && row.chance !== null));

    // Production UI, menu row ids, burnt outputs, and station ops come straight from content scripts and configs.
    assert.equal(recipe('smelt:iron_bar').station_op, 'Smelt');
    assert.equal(recipe('smelt:iron_bar').ui, 'make_x');
    assert.equal(recipe('smelt:iron_bar').menu_item, id('iron_bar'));
    assert.equal(recipe('smelt:molten_glass').station_op, null);
    assert.equal(recipe('smelt:molten_glass').ui, 'direct');
    assert.equal(recipe('smelt:mcannonball').ui, 'direct');
    assert.equal(nails.ui, 'main_make');
    assert.equal(nails.menu_item, id('nails'));
    assert.equal(recipe('fletch:unstrung_yew_shortbow:yew_logs').ui, 'make_x');
    assert.equal(recipe('fletch:unstrung_yew_shortbow:yew_logs').menu_item, id('yew_shortbow'));
    assert.equal(recipe('craft:sapphire_ring').ui, 'main_make');
    assert.equal(recipe('craft:sapphire_ring').menu_item, id('invis_ring1'));
    assert.equal(recipe('craft:silver_sickle').ui, 'make_x');
    assert.equal(recipe('craft:silver_sickle').menu_item, id('silver_sickle'));
    assert.equal(recipe('spin:bow_string').station_op, 'Spin');
    assert.equal(recipe('spin:bow_string').menu_item, id('flax'));
    assert.equal(recipe('craft:pot_empty:fire').station_op, 'Fire');
    assert.equal(recipe('craft:pot_empty:fire').menu_item, id('pot_unfired'));
    assert.equal(gloves.ui, 'choice');
    assert.ok(gloves.choice_label?.includes('Leather gloves'));
    assert.equal(recipe('combine:pizza_base:bucket_water').ui, 'choice');
    assert.equal(recipe('combine:pizza_base:bucket_water').choice_label, 'Pizza dough.');
    assert.equal(recipe('cook:cooked_chicken:raw_chicken').burnt_output, id('burnt_chicken'));
    assert.ok(recipe('cook:trout:raw_trout').burnt_output !== null);
    assert.equal(recipe('craft:opal').burnt_output, id('crushed_gemstone'));

    // Every placeable station, windmill, and loc-based harvest carries real map placements outside Tutorial Island.
    assert.deepEqual(
        facts.stations.map((s) => s.station),
        ['anvil', 'cooking_fire', 'cooking_range', 'furnace', 'potters_wheel', 'pottery_oven', 'spinning_wheel'],
    );
    for (const st of facts.stations) {
        assert.ok(st.locs.length > 0, `${st.station}: locs`);
        assert.ok(st.sites.length > 0, `${st.station}: sites`);
    }
    assert.ok(facts.windmills.length >= 4);
    assert.ok(facts.windmills.some((w) => w.free && w.control_op === 'Operate' && w.bin_op === 'Empty'));
    assert.equal(harvest('pick:flax').op, 'Pick');
    assert.ok(harvest('pick:flax').sites.length > 0);
    assert.ok(harvest('fill:bucket_water:well').sites.length > 0);
    assert.deepEqual(harvest('npc:wool').sites, []);

    // Generation is deterministic.
    assert.deepEqual(extractRecipesFacts(content), facts);
}
