import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

import { declaredEngineCommands, engineHandlerRelative, parseDebugprocSource, sharedTestBlocks } from './extractors/debug.ts';
import { revisions } from './generate.ts';

const handlerPath = path.join(revisions.find((spec) => spec.revision === 289)!.engine, engineHandlerRelative());
const handler = fs.readFileSync(handlerPath, 'utf8');
const real289Content = revisions.find((spec) => spec.revision === 289)!.content;
const shared289 = sharedTestBlocks(real289Content);
const questRows = parseDebugprocSource(
    fs.readFileSync(path.join(real289Content, 'scripts/_test/scripts/cheats/cheat_quest.rs2'), 'utf8'),
    'scripts/_test/scripts/cheats/cheat_quest.rs2',
    new Map(),
    shared289,
);
const questByName = new Map(questRows.map((row) => [row.name, row]));
for (const [name, destructive] of [
    ['~quest', true],
    ['~quests', true],
    ['~resetquests', true],
    ['~completequests', true],
    ['~cq', true],
    ['~rq', true],
] as const) {
    assert.equal(questByName.get(name)?.destructive, destructive, `${name} destructive`);
}
const sourceRows = (relative: string) =>
    parseDebugprocSource(fs.readFileSync(path.join(real289Content, relative), 'utf8'), relative, new Map(), shared289);
assert.equal(sourceRows('scripts/_test/scripts/cheats/cheat_maxme.rs2').find((row) => row.name === '~maxme')?.destructive, false);
assert.equal(sourceRows('scripts/_test/scripts/cheats/cheat_other.rs2').find((row) => row.name === '~addxp')?.destructive, false);
assert.equal(sourceRows('scripts/_test/scripts/cheats/cheat_clearinv.rs2').find((row) => row.name === '~clearinv')?.destructive, true);
assert.equal(sourceRows('scripts/_test/scripts/cheats/cheat_magic.rs2').find((row) => row.name === '~giverunes')?.destructive, false);
assert.equal(sourceRows('scripts/_test/scripts/engine/debug_stat.rs2').find((row) => row.name === '~minstat')?.destructive, true);
assert.equal(sourceRows('scripts/_test/scripts/engine/debug_stat.rs2').find((row) => row.name === '~stat_boost')?.destructive, false);
assert.equal(sourceRows('scripts/_test/scripts/cheats/cheat_teles.rs2').find((row) => row.name === '~east')?.destructive, false);
assert.equal(sourceRows('scripts/_test/scripts/cheats/cheat_serverstats.rs2').find((row) => row.name === '~lag')?.destructive, false);
assert.equal(sourceRows('scripts/_test/scripts/cheats/cheat_help.rs2').find((row) => row.name === '~help')?.destructive, true);
assert.equal(sourceRows('scripts/_test/scripts/cheats/cheat_treasuretrails.rs2').find((row) => row.name === '~giveclues')?.destructive, true);
assert.equal(sourceRows('scripts/_test/scripts/cheats/cheat_interactions.rs2').find((row) => row.name === '~itest')?.destructive, true);
assert.equal(sourceRows('scripts/_test/scripts/cheats/cheat_treasuretrails.rs2').find((row) => row.name === '~giveclues')?.category, 'Item');
for (const [name, destructive] of [
    ['minme', true],
    ['give', false],
    ['givebank', false],
    ['tele', false],
    ['setstat', false],
    ['advancestat', false],
    ['setvar', false],
    ['speed', false],
    ['reload', false],
    ['locadd', false],
    ['getvar', false],
] as const) {
    assert.equal(declaredEngineCommands(handler).find((row) => row.name === name)?.destructive, destructive, `${name} destructive`);
}
