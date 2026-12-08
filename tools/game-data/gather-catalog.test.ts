import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { extractGatherCatalogFacts, extractGatherCatalogFiles, GATHER_CATALOG_FILE } from './extractors/gather-catalog.ts';
import type { CatalogBank } from './extractors/bank-catalog.ts';

/**
 * The gather catalog is derived entirely from the selected content tree. These
 * fixtures build the minimal content shape the extractor reads — two fishing
 * keeper NPC configs with `owned_shop` rows, the two shop inventories (gear
 * plus raw fish that must be filtered out of the price tables), an npc pack
 * with the whirlpool and keeper aliases, and one `.jm2` spawn placement per
 * keeper — plus the item database the generator joins stock aliases to display
 * names and prices, and the content-derived bank catalog the vendors restock
 * at.
 *
 * Every number here is synthetic test scaffolding: npc/whirlpool ids and shop
 * prices that exist only in the fixture, and mapsquares placed in a tile range
 * the real game world never uses. No real game coordinate, item id or shop
 * price appears in this file (ADR 0019).
 */

/** Synthetic keeper/whirlpool npc ids and spawn geometry. */
const NPC = {
    gerrant: 800,
    harry: 801,
    decoy: 805,
    whirlpoolFresh: 810,
    whirlpoolSalt: 811,
};
const GERRANT_SPAWN = { mx: 2, mz: 3, lx: 4, lz: 5 };
const HARRY_SPAWN = { mx: 5, mz: 6, lx: 7, lz: 8 };
function world(t: { mx: number; mz: number; lx: number; lz: number }) {
    return { x: t.mx * 64 + t.lx, z: t.mz * 64 + t.lz };
}

function fixtureContent(): string {
    const content = fs.mkdtempSync(path.join(os.tmpdir(), 'gather-catalog-'));
    const files: Record<string, string> = {
        'scripts/keep.npc': [
            '[gerrant]',
            'name=Gerrant',
            'param=owned_shop,fishingshop',
            '[harry]',
            'name=Harry',
            'param=owned_shop,fishingshop2',
        ].join('\n') + '\n',
        // Gerrant stocks the full gear set plus raw fish; Harry stocks a subset
        // of the gear plus the same raw fish. Raw fish are caught, not sold as
        // shop stock, so neither price table may carry them.
        'scripts/keep.inv': [
            '[fishingshop]',
            'restock=yes',
            'stock1=net,5,100',
            'stock2=fishing_rod,10,50',
            'stock3=fly_fishing_rod,10,50',
            'stock4=harpoon,10,50',
            'stock5=lobster_pot,20,50',
            'stock6=big_net,20,50',
            'stock7=fishing_bait,20,50',
            'stock8=feather,20,50',
            'stock9=raw_shrimp,3,50',
            'stock10=raw_sardine,1,50',
            '[fishingshop2]',
            'restock=yes',
            'stock1=net,5,100',
            'stock2=fishing_rod,10,50',
            'stock3=harpoon,10,50',
            'stock4=lobster_pot,20,50',
            'stock5=big_net,20,50',
            'stock6=fishing_bait,20,50',
            'stock7=raw_shrimp,3,50',
            'stock8=raw_sardine,1,50',
        ].join('\n') + '\n',
        'pack/npc.pack': [
            `${NPC.whirlpoolFresh}=macro_whirlpool_freshfish`,
            `${NPC.whirlpoolSalt}=macro_whirlpool_saltfish`,
            `${NPC.decoy}=some_other_npc`,
            `${NPC.gerrant}=gerrant`,
            `${NPC.harry}=harry`,
        ].join('\n') + '\n',
        // Gerrant spawns one tile above a LINK_BELOW bridge tile, so his stand
        // must shift to the ground plane; Harry spawns directly on the ground.
        'maps/m2_3.jm2': [
            '==== MAP ====',
            `1 ${GERRANT_SPAWN.lx} ${GERRANT_SPAWN.lz}: f2`,
            '==== NPC ====',
            `1 ${GERRANT_SPAWN.lx} ${GERRANT_SPAWN.lz}: ${NPC.gerrant}`,
        ].join('\n') + '\n',
        'maps/m5_6.jm2': [
            '==== NPC ====',
            `0 ${HARRY_SPAWN.lx} ${HARRY_SPAWN.lz}: ${NPC.harry}`,
        ].join('\n') + '\n',
    };
    for (const [relative, text] of Object.entries(files)) {
        fs.mkdirSync(path.dirname(path.join(content, relative)), { recursive: true });
        fs.writeFileSync(path.join(content, relative), text);
    }
    return content;
}

// Synthetic item database: display-case names and synthetic costs. The raw
// fish rows exist only to prove the price tables filter them out.
const items = [
    { alias: 'net', name: 'Small fishing net', cost: 11 },
    { alias: 'fishing_rod', name: 'Fishing rod', cost: 12 },
    { alias: 'fly_fishing_rod', name: 'Fly fishing rod', cost: 13 },
    { alias: 'harpoon', name: 'Harpoon', cost: 14 },
    { alias: 'lobster_pot', name: 'Lobster pot', cost: 15 },
    { alias: 'big_net', name: 'Big fishing net', cost: 16 },
    { alias: 'fishing_bait', name: 'Fishing bait', cost: 17 },
    { alias: 'feather', name: 'Feather', cost: 18 },
    { alias: 'raw_shrimp', name: 'Raw shrimp', cost: 19 },
    { alias: 'raw_sardine', name: 'Raw sardine', cost: 21 },
];

// The two restock banks the vendors point at, as the content-derived bank
// catalog would carry them (synthetic tiles).
const bankCatalog: readonly CatalogBank[] = [
    { name: 'Draynor', tile: { x: 100, z: 200, level: 0 } },
    { name: 'Catherby', tile: { x: 300, z: 400, level: 0 } },
];

{
    const content = fixtureContent();
    const facts = extractGatherCatalogFacts(content, items, bankCatalog);
    // Display-case keys, sorted, raw fish excluded from both shops.
    assert.deepEqual(facts.fishing_shop_costs, {
        'Big fishing net': 16,
        'Feather': 18,
        'Fishing bait': 17,
        'Fishing rod': 12,
        'Fly fishing rod': 13,
        'Harpoon': 14,
        'Lobster pot': 15,
        'Small fishing net': 11,
    }, 'the union of both shops prices every stocked gear alias, display-case, raw fish excluded');
    // Gerrant-only gear: fly fishing rod and feather, lowercase and sorted.
    assert.deepEqual(facts.gerrant_only_fishing, ['feather', 'fly fishing rod'], 'Gerrant-only gear is lowercase and sorted, raw fish excluded');
    assert.deepEqual(facts.whirlpool_ids, [NPC.whirlpoolFresh, NPC.whirlpoolSalt], 'whirlpool npc ids are sorted and non-whirlpool npcs are excluded');
    // Gerrant's stand shifts plane 1 -> 0 through the LINK_BELOW tile; Harry's
    // stays on the ground plane. Bank stands come from the bank catalog.
    const gerrantStand = world(GERRANT_SPAWN);
    const harryStand = world(HARRY_SPAWN);
    assert.deepEqual(facts.gerrant, {
        keeper: 'Gerrant',
        stand: { x: gerrantStand.x, z: gerrantStand.z, level: 0 },
        bank_stand: { x: 100, z: 200, level: 0 },
    }, 'Gerrant: content keeper name, LINK_BELOW-shifted stand, Draynor bank stand');
    assert.deepEqual(facts.harry, {
        keeper: 'Harry',
        stand: { x: harryStand.x, z: harryStand.z, level: 0 },
        bank_stand: { x: 300, z: 400, level: 0 },
    }, 'Harry: content keeper name, ground stand, Catherby bank stand');

    const files = extractGatherCatalogFiles(content, items, bankCatalog);
    assert.deepEqual(Object.keys(files), [GATHER_CATALOG_FILE], 'the catalog is emitted as gather-catalog.json');
    assert.deepEqual(JSON.parse(files[GATHER_CATALOG_FILE]), { schema: 2, facts }, 'the file is schema 2 wrapping the facts');
    fs.rmSync(content, { recursive: true });
}

// A stocked alias missing from the item database fails closed instead of
// silently dropping the row.
{
    const content = fixtureContent();
    assert.throws(
        () => extractGatherCatalogFacts(content, items.filter(item => item.alias !== 'fishing_rod'), bankCatalog),
        /fishingshop stock names unknown item fishing_rod/,
        'an unresolved stock alias is refused',
    );
    fs.rmSync(content, { recursive: true });
}

// A keeper without an owned_shop row fails closed.
{
    const content = fixtureContent();
    fs.writeFileSync(path.join(content, 'scripts/keep.npc'), '[gerrant]\nname=Gerrant\nparam=owned_shop,fishingshop\n');
    assert.throws(
        () => extractGatherCatalogFacts(content, items, bankCatalog),
        /missing owned_shop for a fishing keeper/,
        'a missing Harry owned_shop is refused',
    );
    fs.rmSync(content, { recursive: true });
}

// A keeper with no spawn placement fails closed rather than guessing a stand.
{
    const content = fixtureContent();
    fs.writeFileSync(path.join(content, 'maps/m2_3.jm2'), '==== NPC ====\n');
    assert.throws(
        () => extractGatherCatalogFacts(content, items, bankCatalog),
        /gerrant has 0 spawn placements, expected exactly 1/,
        'a keeper without a spawn placement is refused',
    );
    fs.rmSync(content, { recursive: true });
}

// A vendor bank missing from the bank catalog fails closed.
{
    const content = fixtureContent();
    assert.throws(
        () => extractGatherCatalogFacts(content, items, []),
        /no Draynor bank for Gerrant's bank stand/,
        'a missing restock bank is refused',
    );
    fs.rmSync(content, { recursive: true });
}