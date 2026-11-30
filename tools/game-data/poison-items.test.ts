import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { extractPoisonItems } from './extractors/poison-items.ts';

// The items whose attacks poison an NPC come from the parsed scripts (the sites that call the procedure
// which starts the NPC poison) and the obj params, not from item names or categories
// (`extractors/poison-items.ts`). Layout and comments never matter, a site whose severity does not come
// from an item parameter is a decode error with file and line.

const params = `[poison_severity]
type=int
default=0
[unrelated]
type=int
default=0
`;

const timer = `[ai_timer,_] ~npc_poison_timer;

[proc,npc_poison_timer]
// damage npc
%npc_poison = sub(%npc_poison, 1);
if (%npc_poison > 0) {
    npc_damage(^hitmark_poison, divide(add(%npc_poison, 4), 5));
} else {
    ~npc_poison_clear;
    return;
}

[proc,npc_poison_clear]
%npc_poison = 0;
npc_settimer(0);

[proc,npc_poison_start](int $severity)
if (~npc_is_attackable() = false) {
    return;
}
if ($severity > %npc_poison) {
    npc_settimer(30);
    %npc_poison = $severity;
}
`;
const applyAndWrapper = `[ai_timer,_] ~npc_poison_timer;

[proc,npc_poison_timer]
%npc_poison = sub(%npc_poison, 1);
if (%npc_poison > 0) {
    npc_damage(^hitmark_poison, divide(add(%npc_poison, 4), 5));
} else {
    ~npc_poison_clear;
    return;
}

[proc,npc_poison_clear]
%npc_poison = 0;
npc_settimer(0);

[proc,npc_poison_start](int $severity)
if (~npc_is_attackable() = false) {
    return;
}
~npc_poison_apply($severity);

[proc,npc_poison_apply](int $severity)
if ($severity > %npc_poison) {
    npc_settimer(30);
    %npc_poison = $severity;
}
`;

const melee = `[label,player_melee_attack]
def_obj $weapon = inv_getobj(worn, ^wearpos_rhand);
if ($weapon ! null) {
    def_int $poison_severity = oc_param($weapon, poison_severity);
    if ($damage > 0 & $poison_severity > 0 & random(4) = 0) { // 1/4 chance to poison
        ~npc_poison_start($poison_severity);
    }
}
`;

const ranged = `[label,player_ranged_attack]
def_int $poison_severity = oc_param($ammo, poison_severity);
if ($damage > 0 & $poison_severity > 0 & random(8) = 0) {
    ~npc_poison_start(max(sub($poison_severity, 14), 0)); // lowered by 14 if ranged attack
}
`;

const spec = `[proc,pvm_dragon_dagger_spec_hit]
def_int $poison_severity = oc_param(inv_getobj(worn, ^wearpos_rhand), poison_severity);
if ($damage > 0 & $poison_severity > 0 & random(4) = 0) {
    ~npc_poison_start($poison_severity);
}
`;

// Not a site of the NPC poison: it poisons another player.
const pvp = `[proc,pvp_melee]
def_int $poison_severity = oc_param($rhand, poison_severity);
if ($damage > 0 & $poison_severity > 0 & random(4) = 0) {
    .queue(poison_player, 0, $poison_severity);
}
`;

type Files = Record<string, string>;
const base: Files = {
    'scripts/skill_combat/scripts/npc/npc_poison.rs2': timer,
    'scripts/skill_combat/scripts/player/player_melee.rs2': melee,
    'scripts/skill_combat/scripts/player/player_ranged.rs2': ranged,
    'scripts/skill_combat/scripts/player/specs/pvm_dragon_dagger.rs2': spec,
    'scripts/skill_combat/scripts/pvp/pvp_melee.rs2': pvp,
};

// obj 1: poisoned dagger (30), obj 2: plain dagger (no param), obj 3: poisoned arrow (20), obj 4: severity zero,
// obj 5: carries only the unrelated param.
const objects = [
    { id: 1, params: new Map<number, number | string>([[10, 30]]) },
    { id: 2, params: new Map<number, number | string>() },
    { id: 3, params: new Map<number, number | string>([[10, '20']]) },
    { id: 4, params: new Map<number, number | string>([[10, 0]]) },
    { id: 5, params: new Map<number, number | string>([[11, 7]]) },
    { id: 6, params: null },
];

function fixture(files: Files, paramText = params): string {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'poison-items-'));
    fs.mkdirSync(path.join(root, 'pack'), { recursive: true });
    fs.mkdirSync(path.join(root, 'scripts/skill_combat/configs'), { recursive: true });
    fs.writeFileSync(path.join(root, 'pack/param.pack'), '10=poison_severity\n11=unrelated\n');
    fs.writeFileSync(path.join(root, 'scripts/skill_combat/configs/combat.param'), paramText);
    for (const [relative, text] of Object.entries(files)) {
        fs.mkdirSync(path.dirname(path.join(root, relative)), { recursive: true });
        fs.writeFileSync(path.join(root, relative), text);
    }
    return root;
}

function extract(files: Files, paramText?: string, objs = objects) {
    const root = fixture(files, paramText);
    try {
        return extractPoisonItems(root, objs).obj_ids;
    } finally {
        fs.rmSync(root, { recursive: true, force: true });
    }
}

const failing = (files: Files, pattern: RegExp, message: string) => {
    assert.throws(() => extract(files), pattern, message);
};

// The facts are the objs with a positive severity.
assert.deepEqual(extract(base), [1, 3], 'objs with a positive poison_severity');

// Non-item poison writers cannot prove that empty equipment clears own poison.
// The same database source can occur as a statement or inside a switch branch.
for (const body of [
    null,
    '~npc_poison_start(db_getfield($spell, spell_table:severity, 0));',
    `switch_int(db_getfield($spell, spell_table:effect, 0)) {
        case 1 : if (npc_type ! immune) ~npc_poison_start(db_getfield($spell, spell_table:severity, 0));
        case 2 : npc_statsub(attack, 1, 0);
    }`,
]) {
    const root = fixture(body === null ? base : {
        ...base,
        'scripts/skill_combat/scripts/spell_effect.rs2': `[ai_queue9,_]\n${body}`,
    });
    try {
        const facts = extractPoisonItems(root, objects);
        assert.deepEqual(facts.obj_ids, [1, 3], 'known item facts remain available');
        assert.equal(facts.item_exclusive, body === null, 'every poison writer must prove an item source');
    } finally {
        fs.rmSync(root, { recursive: true, force: true });
    }
}
// Revision 377 separates the item-facing wrapper from the procedure that stores the severity.
const applyItemSites = { ...base, 'scripts/skill_combat/scripts/npc/npc_poison.rs2': applyAndWrapper };
{
    const root = fixture(applyItemSites);
    try {
        const facts = extractPoisonItems(root, objects);
        assert.deepEqual(facts.obj_ids, [1, 3], 'item callers of the forwarding wrapper still identify poisoned objs');
        assert.equal(facts.item_exclusive, true, 'a forwarding wrapper does not weaken item-only proof');
    } finally {
        fs.rmSync(root, { recursive: true, force: true });
    }
}

// Smoke uses the core apply procedure directly; its database severity is not an item source.
{
    const root = fixture({
        ...applyItemSites,
        'scripts/skill_combat/scripts/ancient_magic.rs2': `[ai_queue9,_]
switch_int(db_getfield($spell_data, magic_spell_table:ancient_effect, 0)) {
    case 1 :
        if (npc_type ! mudskipper_ogre) ~npc_poison_apply(db_getfield($spell_data, magic_spell_table:poison_severity, 0));
    case 2 :
        npc_statsub(attack, 1, 0);
}
`,
    });
    try {
        const facts = extractPoisonItems(root, objects);
        assert.deepEqual(facts.obj_ids, [1, 3], 'mixed item and spell sources retain their item-derived obj ids');
        assert.equal(facts.item_exclusive, false, 'a database-backed spell source prevents item-exclusive proof');
    } finally {
        fs.rmSync(root, { recursive: true, force: true });
    }
}

// A forwarded severity, such as reapplying an NPC's stored poison, has no item-only source proof.
for (const reassignment of ['', '$severity = 100;']) {
    const root = fixture({
        ...applyItemSites,
        'scripts/poison-reapply.rs2': `[proc,npc_reapply_poison](int $severity)
${reassignment}
~npc_poison_start($severity);
`,
    });
    try {
        if (reassignment) {
            assert.throws(() => extractPoisonItems(root, objects), /must be defined once and never reassigned/);
        } else {
            const facts = extractPoisonItems(root, objects);
            assert.deepEqual(facts.obj_ids, [1, 3], 'forwarded severity does not discard the known item sources');
            assert.equal(facts.item_exclusive, false, 'an unproved parameter source cannot certify item exclusivity');
        }
    } finally {
        fs.rmSync(root, { recursive: true, force: true });
    }
}

// An obj without the param takes the content default.
assert.deepEqual(
    extract(base, params.replace('[poison_severity]\ntype=int\ndefault=0', '[poison_severity]\ntype=int\ndefault=5')),
    [1, 2, 3, 5, 6],
    'the content default applies to an obj without the param; a zero stays zero',
);

// Layout and comments never matter.
const spaced = (text: string) => text
    .replace(/^[ \t]+/gm, '')
    .replace(/\bif \(/g, 'if(')
    .replace(/;\n(?=[^\n}])/g, '; /* inline */ // trailing\n\n');
assert.deepEqual(extract(Object.fromEntries(Object.entries(base).map(([file, text]) => [file, spaced(text)]))), [1, 3]);

// A site is what makes an item poisonous: without a call of the start procedure there are no facts.
{
    const files = { ...base };
    delete files['scripts/skill_combat/scripts/player/player_melee.rs2'];
    delete files['scripts/skill_combat/scripts/player/player_ranged.rs2'];
    delete files['scripts/skill_combat/scripts/player/specs/pvm_dragon_dagger.rs2'];
    failing(files, /npc_poison\.rs2:\d+: poison items: no script calls npc_poison_start/, 'no call site');
}

// The player-poisoning path (`poison_player`) is not a site; a param only it reads gives no facts.
assert.deepEqual(extract(base, undefined, [{ id: 9, params: new Map([[11, 3]]) }, ...objects.slice(0, 1)]), [1]);

// A site's severity must be one local read from an item parameter.
failing(
    { ...base, 'scripts/skill_combat/scripts/player/player_melee.rs2': melee.replace('~npc_poison_start($poison_severity)', '~npc_poison_start(20)') },
    /player_melee\.rs2:\d+: the severity 20 must read exactly one local variable/,
    'a literal severity',
);
failing(
    { ...base, 'scripts/skill_combat/scripts/player/player_melee.rs2': melee.replace('oc_param($weapon, poison_severity)', 'npc_param(poison_severity)') },
    /player_melee\.rs2:\d+: \$poison_severity is not an item parameter read/,
    'severity from an NPC parameter',
);
failing(
    { ...base, 'scripts/skill_combat/scripts/player/player_melee.rs2': melee.replace('~npc_poison_start($poison_severity)', '~npc_poison_start(add($poison_severity, random(10)))') },
    /player_melee\.rs2:\d+: the severity add\(\$poison_severity, random\(10\)\) uses a value other than/,
    'severity with a random term',
);
failing(
    { ...base, 'scripts/skill_combat/scripts/player/player_melee.rs2': melee.replace('~npc_poison_start($poison_severity);', '$poison_severity = 99;\n        ~npc_poison_start($poison_severity);') },
    /player_melee\.rs2:\d+: \$poison_severity must be defined once and never reassigned/,
    'a reassigned local',
);
failing(
    { ...base, 'scripts/skill_combat/scripts/player/player_melee.rs2': melee.replace('~npc_poison_start($poison_severity);', '~npc_poison_start($poison_severity, 1);') },
    /player_melee\.rs2:\d+: npc_poison_start takes one severity/,
    'a second argument',
);
failing(
    { ...base, 'scripts/skill_combat/scripts/player/player_melee.rs2': melee.replace('~npc_poison_start($poison_severity);', 'def_int $x = ~npc_poison_start($poison_severity);') },
    /player_melee\.rs2:\d+: unsupported use of npc_poison_start/,
    'the start procedure used as a value',
);
// A body that cannot be parsed is a decode error with file and line.
failing(
    { ...base, 'scripts/skill_combat/scripts/player/player_melee.rs2': melee.replace('if ($weapon ! null) {', 'if ($weapon ! null) {\n{') },
    /player_melee\.rs2:\d+: cannot decode/,
    'an unparsable site',
);

// The timer and the start procedure must be unique and recognizable.
failing(
    { ...base, 'scripts/skill_combat/scripts/npc/npc_poison.rs2': timer.replace('%npc_poison = sub(%npc_poison, 1);', '%npc_poison = sub(%npc_poison, 2);') },
    /npc_poison\.rs2:\d+: poison timer npc_poison_timer: expected one countdown/,
    'a timer that does not count down by one',
);
failing(
    { ...base, 'scripts/skill_combat/scripts/npc/npc_poison.rs2': timer.replace('%npc_poison = $severity;', '%npc_poison = add($severity, 1);') },
    /npc_poison\.rs2:\d+: expected one procedure that stores its parameter in %npc_poison, found 0/,
    'a start procedure that changes the severity',
);
failing(
    { ...base, 'scripts/skill_combat/scripts/npc/npc_poison.rs2': timer.replace('npc_damage(^hitmark_poison', 'npc_damage(^hitmark_burn') },
    /^Error: poison items: expected one procedure that deals \^hitmark_poison to an NPC, found 0; no script mentions \^hitmark_poison$/,
    'no poison timer and no file mentions the hitmark: the one error without a location',
);
{
    // A file that mentions the hitmark in a non-procedure section is named, with that section's line.
    const label = timer.replace('[proc,npc_poison_timer]', '[label,npc_poison_timer]');
    const line = label.split('\n').indexOf('[label,npc_poison_timer]') + 2;
    failing(
        { ...base, 'scripts/skill_combat/scripts/npc/npc_poison.rs2': label },
        new RegExp(`^Error: scripts/skill_combat/scripts/npc/npc_poison\\.rs2:${line}: poison items: expected one procedure that deals \\^hitmark_poison to an NPC, found 0$`),
        'a non-procedure section that mentions the hitmark names its file and section line',
    );
}
failing(
    { ...base, 'scripts/skill_combat/scripts/npc/npc_poison.rs2': timer.replace('npc_damage(^hitmark_poison', 'def_int $mark = ^hitmark_poison;\n    npc_damage(^hitmark_burn') },
    /npc_poison\.rs2:\d+: poison items: expected one procedure that deals \^hitmark_poison to an NPC, found 0/,
    'a procedure names the hitmark but does not deal it',
);
failing(
    { ...base, 'scripts/skill_combat/scripts/npc/other_poison.rs2': timer.replace(/npc_poison/g, 'npc_venom').replace(/%npc_venom/g, '%npc_venom') },
    /(?:npc_poison|other_poison)\.rs2:\d+: poison items: expected one procedure that deals \^hitmark_poison to an NPC, found 2 \(/,
    'two timers',
);

// A start procedure that is found twice, or a parameter the content does not define, names the content location.
failing(
    { ...base, 'scripts/skill_combat/scripts/npc/npc_poison.rs2': `${timer}\n[proc,npc_poison_again](int $other)\n%npc_poison = $other;\n` },
    /npc_poison\.rs2:\d+: expected one procedure that stores its parameter in %npc_poison, found 2/,
    'two start procedures',
);
assert.throws(
    () => extract(base, params.replace('type=int\ndefault=0\n[unrelated]', 'type=string\ndefault=0\n[unrelated]')),
    /player_(?:melee|ranged)\.rs2:\d+: poison items: poison_severity is not an integer parameter/,
);

// An obj with a malformed value is refused, at the site that reads the parameter.
assert.throws(
    () => extract(base, undefined, [{ id: 1, params: new Map<number, number | string>([[10, 'x']]) }]),
    /player_(?:melee|ranged)\.rs2:\d+: poison items: obj 1 has non-integer poison_severity x/,
);
assert.throws(
    () => extract(base, undefined, [{ id: 2, params: new Map() }]),
    /player_(?:melee|ranged)\.rs2:\d+: poison items: no obj has a positive poison_severity/,
);

console.log('poison items regressions passed');
