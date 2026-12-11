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

    // Every row is addressable by a unique id and sorted, so the Rust decoder can refuse disorder.
    const ids = facts.recipes.map((row) => row.id);
    assert.deepEqual(ids, [...ids].sort());
    assert.equal(new Set(ids).size, ids.length);
    const shops = facts.shops.map((row) => row.inv);
    assert.deepEqual(shops, [...shops].sort());
    assert.ok(facts.harvests.some((row) => row.id === 'npc:wool' && row.chance !== null));

    // Generation is deterministic.
    assert.deepEqual(extractRecipesFacts(content), facts);
}
