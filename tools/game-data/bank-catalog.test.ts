import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { extractBankCatalog } from './extractors/bank-catalog.ts';
import type { NpcBankAccess } from './extractors/banks.ts';

/**
 * Content-derived bank discovery. These fixtures build the minimal content
 * tree the extractor reads — a loc pack and loc configs, map labels, and one
 * or more `.jm2` maps carrying the LOC/NPC/MAP sections that drive booth,
 * chest, NPC-banker and ladder detection.
 *
 * Every number here is syntheti  test scaffolding, chosen in a tile range the
 * real game world n ver uses and keyed to loc/npc ids that exist only in the
 * fixture: no real game coordinate, item id or shop price appears in this file
 * (ADR 0019). The mapsquares, labels and placements are placed by hand so the
 * cluster/label radii still exercise the real geometry rules.
 */

/** Synthetic mapsquare/local geometry: world = mx*64+lx, mz*64+lz. */
const M = {
    // LINK_BELOW booth: plane 1 over a bridge tile, far from any real place.
    linkBelow: { mx: 3, mz: 4, lx: 5, lz: 6 },
    // East/West split: two booths 48 tiles apart on one label.
    west: { mx: 6, mz: 7, lx: 8, lz: 9 },
    east: { mx: 6, mz: 7, lx: 56, lz: 9 },
    // Duel Arena chest.
    chest: { mx: 9, mz: 10, lx: 11, lz: 12 },
    // NPC banker beside the Draynor booth (suppression).
    banker: { mx: 3, mz: 4, lx: 7, lz: 6 },
    // Mage Arena banker + cellar ladder.
    gundai: { mx: 12, mz: 13, lx: 14, lz: 15 },
    ladder: { mx: 12, mz: 13, lx: 16, lz: 17 },
    ladderSecond: { mx: 12, mz: 13, lx: 18, lz: 17 },
    // Canonical-order test: Catherby and Draynor booths.
    catherbyBooth: { mx: 15, mz: 16, lx: 17, lz: 18 },
    draynorBooth: { mx: 19, mz: 20, lx: 21, lz: 22 },
};

function world(t: { mx: number; mz: number; lx: number; lz: number }) {
    return { x: t.mx * 64 + t.lx, z: t.mz * 64 + t.lz };
}

function fixture(): string {
    const content = fs.mkdtempSync(path.join(os.tmpdir(), 'bank-catalog-'));
    for (const dir of ['pack', 'scripts', 'maps']) fs.mkdirSync(path.join(content, dir));
    fs.writeFileSync(path.join(content, 'pack/loc.pack'), [
        '10=bank_booth',
        '11=open_chest',
        '12=magearena_ladder_to_cellar',
    ].join('\n') + '\n');
    fs.writeFileSync(path.join(content, 'scripts/banks.loc'), [
        '[bank_booth]',
        'name=Bank booth',
        'op1=Use-quickly',
        '[open_chest]',
        'name=Open chest',
        'op1=Bank',
        '[magearena_ladder_to_cellar]',
        'name=Ladder',
        'op1=Climb-down',
    ].join('\n') + '\n');
    return content;
}

/** Map labels as the real `maps/labels.txt` spells them: `=Name,x,z,plane`. */
function writeLabels(content: string, labels: ReadonlyArray<readonly [string, number, number]>): void {
    fs.writeFileSync(path.join(content, 'maps/labels.txt'),
        labels.map(([name, x, z]) => `=${name},${x},${z},0`).join('\n') + '\n');
}

function writeMap(content: string, mapsquare: string, sections: ReadonlyArray<readonly [string, string[]]>): void {
    const text = sections.map(([name, rows]) => `==== ${name} ====\n${rows.join('\n')}`).join('\n') + '\n';
    fs.writeFileSync(path.join(content, `maps/${mapsquare}.jm2`), text);
}

function npcAccess(id: number, alias: string, file: string): NpcBankAccess {
    return { id, alias, name: 'Banker', op: 3, action: 'Bank', choose: null, sources: [{ file, first: 1, last: 1 }] };
}

// A booth on a LINK_BELOW bridge tile shifts to the ground plane, exactly as
// the bank catalog's placement loop does for loc placements.
{
    const content = fixture();
    const t = world(M.linkBelow);
    writeLabels(content, [['Draynor Village', t.x, t.z]]);
    writeMap(content, `m${M.linkBelow.mx}_${M.linkBelow.mz}`, [
        ['MAP', [`1 ${M.linkBelow.lx} ${M.linkBelow.lz}: f2`]],
        ['LOC', [`1 ${M.linkBelow.lx} ${M.linkBelow.lz}: 10`]],
    ]);
    const banks = extractBankCatalog(content, []);
    assert.equal(banks.length, 1, 'one booth derives one bank');
    assert.deepEqual(banks[0].tile, { x: t.x, z: t.z, level: 0 }, 'a plane-1 booth on a LINK_BELOW tile shifts to level 0');
    fs.rmSync(content, { recursive: true });
}

// Two booth clusters within one place's label radius split West (smaller x)
// and East; the roster then orders them East-then-West.
{
    const content = fixture();
    const w = world(M.west);
    const e = world(M.east);
    writeLabels(content, [['Varrock', w.x, w.z]]);
    writeMap(content, `m${M.west.mx}_${M.west.mz}`, [
        ['LOC', [
            `0 ${M.west.lx} ${M.west.lz}: 10`,
            `0 ${M.east.lx} ${M.east.lz}: 10`,
        ]],
    ]);
    const banks = extractBankCatalog(content, []);
    assert.deepEqual(banks.map((bank) => bank.name), ['Varrock East', 'Varrock West'], 'two clusters at one place split into the canonical East-then-West order');
    const west = banks.find((bank) => bank.name === 'Varrock West')!;
    const east = banks.find((bank) => bank.name === 'Varrock East')!;
    assert.ok(west.tile.x < east.tile.x, 'West is the smaller-x cluster');
    assert.ok(e.x - w.x > 16, 'the two booths are separate clusters');
    fs.rmSync(content, { recursive: true });
}

// A chest bank named by its rule carries the rule's object access plus the
// open-first step (Duel Arena: Open chest / Bank, opening Closed chest first).
{
    const content = fixture();
    const t = world(M.chest);
    writeLabels(content, [['Duel Arena', t.x, t.z]]);
    writeMap(content, `m${M.chest.mx}_${M.chest.mz}`, [
        ['LOC', [`0 ${M.chest.lx} ${M.chest.lz}: 11`]],
    ]);
    const banks = extractBankCatalog(content, []);
    assert.equal(banks.length, 1, 'one chest derives one bank');
    assert.equal(banks[0].name, 'Duel Arena');
    assert.deepEqual(banks[0].access, {
        name: 'Open chest',
        op: 'Bank',
        openFirst: { name: 'Closed chest', op: 'Open' },
    }, 'the Duel Arena rule supplies the chest object and the open-first step');
    fs.rmSync(content, { recursive: true });
}

// An NPC banker standing beside a booth bank belongs to it and is suppressed,
// not derived as a second bank.
{
    const content = fixture();
    const booth = world(M.linkBelow);
    const banker = world(M.banker);
    writeLabels(content, [['Draynor Village', booth.x, booth.z]]);
    writeMap(content, `m${M.linkBelow.mx}_${M.linkBelow.mz}`, [
        ['LOC', [`0 ${M.linkBelow.lx} ${M.linkBelow.lz}: 10`]],
        ['NPC', [`0 ${M.banker.lx} ${M.banker.lz}: 800`]],
    ]);
    const banks = extractBankCatalog(content, [npcAccess(800, 'draynor_banker', 'scripts/areas/area_draynor/scripts/banker.rs2')]);
    assert.equal(banks.length, 1, 'a banker beside a booth does not derive a second bank');
    assert.equal(banks[0].name, 'Draynor');
    assert.equal(banks[0].npcAccess, undefined, 'the suppressed banker is not recorded');
    assert.ok(Math.max(Math.abs(booth.x - banker.x), Math.abs(booth.z - banker.z)) <= 14, 'the banker is within the suppression radius');
    fs.rmSync(content, { recursive: true });
}

// A Mage Arena banker with no nearby label falls back to its content area
// directory, and the cellar ladder loc placement becomes the bank approach.
{
    const content = fixture();
    const gundai = world(M.gundai);
    const ladder = world(M.ladder);
    writeLabels(content, []);
    writeMap(content, `m${M.gundai.mx}_${M.gundai.mz}`, [
        ['NPC', [`0 ${M.gundai.lx} ${M.gundai.lz}: 802`]],
        ['LOC', [`0 ${M.ladder.lx} ${M.ladder.lz}: 12`]],
    ]);
    const banks = extractBankCatalog(content, [npcAccess(802, 'gundai', 'scripts/areas/area_mage_arena/scripts/mage_arena.rs2')]);
    assert.equal(banks.length, 1, 'the ladder alone is not a bank');
    const mageArena = banks[0];
    assert.equal(mageArena.name, 'Mage Arena', 'the area directory names the bank');
    assert.deepEqual(mageArena.npcAccess, { name: 'Banker', op: 'Bank' }, 'the banker is recorded as npc access');
    assert.deepEqual(mageArena.approach, { x: ladder.x, z: ladder.z, level: 0 }, 'the cellar ladder placement is the approach');
    assert.ok(gundai.x !== ladder.x, 'the banker and the ladder are distinct tiles');
    fs.rmSync(content, { recursive: true });
}

// Revision 377 carries the ladder loc config but no placement: the bank still
// derives, and the approach stays unset rather than failing.
{
    const content = fixture();
    writeLabels(content, []);
    writeMap(content, `m${M.gundai.mx}_${M.gundai.mz}`, [
        ['NPC', [`0 ${M.gundai.lx} ${M.gundai.lz}: 802`]],
    ]);
    const banks = extractBankCatalog(content, [npcAccess(802, 'gundai', 'scripts/areas/area_mage_arena/scripts/mage_arena.rs2')]);
    assert.equal(banks.length, 1);
    assert.equal(banks[0].name, 'Mage Arena');
    assert.equal(banks[0].approach, undefined, 'no ladder placement leaves the approach unset');
    fs.rmSync(content, { recursive: true });
}

// An ambiguous ladder roster refuses generation.
{
    const content = fixture();
    writeLabels(content, []);
    writeMap(content, `m${M.gundai.mx}_${M.gundai.mz}`, [
        ['NPC', [`0 ${M.gundai.lx} ${M.gundai.lz}: 802`]],
        ['LOC', [`0 ${M.ladder.lx} ${M.ladder.lz}: 12`, `0 ${M.ladderSecond.lx} ${M.ladderSecond.lz}: 12`]],
    ]);
    assert.throws(
        () => extractBankCatalog(content, [npcAccess(802, 'gundai', 'scripts/areas/area_mage_arena/scripts/mage_arena.rs2')]),
        /magearena_ladder_to_cellar has 2 placements, expected exactly 1/,
        'two ladder placements are refused',
    );
    fs.rmSync(content, { recursive: true });
}

// Derived banks come back in the canonical roster order, so NamedBankFacts,
// the generated catalog and any UI dropdown stay stable across regenerations.
{
    const content = fixture();
    // Catherby and Draynor booths plus a Mage Arena banker are emitted from
    // maps in reverse canonical order; the roster must reorder them.
    const catherby = world(M.catherbyBooth);
    const draynor = world(M.draynorBooth);
    writeLabels(content, [['Catherby', catherby.x, catherby.z], ['Draynor Village', draynor.x, draynor.z]]);
    writeMap(content, `m${M.catherbyBooth.mx}_${M.catherbyBooth.mz}`, [['LOC', [`0 ${M.catherbyBooth.lx} ${M.catherbyBooth.lz}: 10`]]]);
    writeMap(content, `m${M.draynorBooth.mx}_${M.draynorBooth.mz}`, [['LOC', [`0 ${M.draynorBooth.lx} ${M.draynorBooth.lz}: 10`]]]);
    writeMap(content, `m${M.gundai.mx}_${M.gundai.mz}`, [
        ['NPC', [`0 ${M.gundai.lx} ${M.gundai.lz}: 802`]],
        ['LOC', [`0 ${M.ladder.lx} ${M.ladder.lz}: 12`]],
    ]);
    const banks = extractBankCatalog(content, [npcAccess(802, 'gundai', 'scripts/areas/area_mage_arena/scripts/mage_arena.rs2')]);
    assert.deepEqual(banks.map((bank) => bank.name), ['Draynor', 'Catherby', 'Mage Arena'], 'canonical roster order wins over derivation order');
    fs.rmSync(content, { recursive: true });
}