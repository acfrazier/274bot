import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

import { apTriggers, parseTriggerHeaders } from './extractors/ap-triggers.ts';
import { extractLocNamesFacts } from './extractors/loc-names.ts';

const root = fs.mkdtempSync(path.join(os.tmpdir(), 'loc-names-'));
const write = (relative: string, text: string) => {
    const file = path.join(root, relative);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, text);
};

write('pack/loc.pack', [
    '2714=hopper_lumbridge',
    '2=rock_ap',
    '3=rock_both',
    '4=gate_by_category',
    '5=rock_item_only',
    '6=plain',
].join('\n'));
write('scripts/configs/test.loc', [
    '[hopper_lumbridge]',
    'name=Hopper',
    '',
    '[rock_ap]',
    'name=Rock',
    'op1=Swim to',
    'op2=Look-at',
    '',
    '[rock_both]',
    'name=Rock',
    'op1=Climb',
    '',
    '[gate_by_category]',
    'name=Gate',
    'category=gate_fixture',
    'op1=Open',
    'op3=Shoot',
    '',
    '[rock_item_only]',
    'name=Rock',
    'op1=Look',
    '',
    '[plain]',
    'name=Plain',
    'op1=Open',
].join('\n'));
write('scripts/test.rs2', [
    '[aploc1,rock_ap]',
    'mes("ap");',
    '[aplocu,rock_ap]',
    'mes("use");',
    '[oploc2,rock_ap]',
    'mes("op");',
    '[aploc1,rock_both]',
    '[oploc1,rock_both]',
    '[aploc1,gate_by_category]',
    '[oploc1,_gate_fixture]',
    '[aploc3,gate_by_category]',
    '[aplocu,rock_item_only]',
    '[oploc1,plain]',
].join('\n'));

const rows = new Map(extractLocNamesFacts(root).rows.map((row) => [row.config, row]));
const ap = (config: string) => (rows.get(config) as { ap_triggers?: unknown } | undefined)?.ap_triggers;

// An aploc with no oploc of the same slot is served by the approach trigger alone; the item use
// (aplocu) is its own slot.
assert.deepEqual(ap('rock_ap'), { ops: ['Swim to'], use_item: 'only' });
// An oploc script on the same slot serves the player standing at the loc; the ap script still serves a click from range.
assert.deepEqual(ap('rock_both'), { ops: [], ops_also_op: ['Climb'] });
// A category oploc counts for every loc of that category, per ScriptProvider.getByTrigger (slot 1 has both).
assert.deepEqual(ap('gate_by_category'), { ops: ['Shoot'], ops_also_op: ['Open'] });
assert.deepEqual(ap('rock_item_only'), { ops: [], use_item: 'only' });
assert.equal(ap('plain'), undefined);

// NPC triggers use the same rule (`wormbrain.rs2:13-14` has both, `charlie.rs2:1` only the ap script).
write('scripts/npc.rs2', [
    '[opnpc1,wormbrain] @talk;',
    '[apnpc1,wormbrain]',
    'if (lineofsight(coord, npc_coord) = false) {',
    '    p_aprange(3);',
    '    return;',
    '}',
    '[apnpc1,grandtree_charlie]',
    '[apnpcu,grandtree_charlie]',
    '[opnpc1,_banker]',
    '[apnpc1,_banker]',
    'if (npc_range(coord) > 2) {',
    '    p_aprange(2);',
    '    return;',
    '}',
    '[apnpc1,death_barman]',
    'p_aprange( 4 );',
    'if (x) { p_aprange(3); }',
].join('\n'));
const npcTriggers = parseTriggerHeaders(root, 'npc');
const npc = (name: string, category: string | null, op: string) => apTriggers({ name, category, opSlots: new Map([[1, op]]) }, 'npc', npcTriggers);
assert.deepEqual(npc('wormbrain', null, 'Talk-to'), { ops: [], ops_also_op: ['Talk-to'] });
assert.deepEqual(npc('grandtree_charlie', null, 'Talk-to'), { ops: ['Talk-to'], use_item: 'only' });
// `p_aprange(n)` in an ap script is the range that script serves the click at.
assert.deepEqual(npc('teller', 'banker', 'Bank'), { ops: [], ops_also_op: ['Bank'], range: 2 });
assert.deepEqual(npc('death_barman', null, 'Talk-to'), { ops: ['Talk-to'], range: 3 });
assert.equal(npc('cook', null, 'Talk-to'), undefined);
// A loc trigger header is not an NPC trigger.
assert.equal(npcTriggers.has('aploc1'), false);

fs.rmSync(root, { recursive: true, force: true });
