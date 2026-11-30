import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { extractDirectionSeek } from './direction-seek.ts';

const SCRIPT = 'scripts/quests/quest_viking/scripts/viking_sigil.rs2';
// A synthetic program with different words and bounds from production content.
const DIRECTION_SCRIPT = [
    '[opheld1,held_token]',
    '~spawn_draugen_butterfly;',
    '~draugen_locate;',
    '[opheld1,charged_token]',
    'mes("Already captured.");',
    '[proc,draugen_locate](coord $target)',
    'if (distance(coord, npc_coord) < 6) {',
    '    mes("The quarry appears.");',
    '    npc_add(map_findsquare(coord, 1, 2, ^map_findsquare_lineofwalk), quarry, 700);',
    '    return;',
    '}',
    'if ($delta_x < 0 & $delta_z > 0) {',
    '    mes("Beacon -1,1");',
    '} else if ($delta_x < 0 & $delta_z < 0) {',
    '    mes("Beacon -1,-1");',
    '} else if ($delta_x > 0 & $delta_z > 0) {',
    '    mes("Beacon 1,1");',
    '} else if ($delta_x > 0 & $delta_z < 0) {',
    '    mes("Beacon 1,-1");',
    '} else if ($delta_x > 0) {',
    '    mes("Beacon 1,0");',
    '} else if ($delta_x < 0) {',
    '    mes("Beacon -1,0");',
    '} else if ($delta_z < 0) {',
    '    mes("Beacon 0,-1");',
    '} else if ($delta_z > 0) {',
    '    mes("Beacon 0,1");',
    '}',
    '[proc,spawn_draugen_butterfly]',
    'def_coord $coord = 0_9_9_9_9;',
    'switch_int(random(4)) {',
    '    case 0 : $coord = 0_1_2_3_4;',
    '    case 1 : $coord = 0_1_2_4_5;',
    '    case 2 : $coord = 0_1_2_5_6;',
    '    case 3 : $coord = 0_1_2_6_7;',
    '}',
    'npc_add(map_findsquare($coord, 0, 12, ^map_findsquare_none), hidden_marker, 700);',
    'settimer(draugen_timer, ~random_range(1, 700));',
].join('\n');

function withContent(script: string | null, run: (content: string) => void) {
    const content = fs.mkdtempSync(path.join(os.tmpdir(), 'direction-seek-'));
    try {
        if (script !== null) {
            const scriptFile = path.join(content, SCRIPT);
            fs.mkdirSync(path.dirname(scriptFile), { recursive: true });
            fs.writeFileSync(scriptFile, script);
            const objectFile = path.join(content, 'scripts/quests/quest_viking/configs/viking.obj');
            fs.mkdirSync(path.dirname(objectFile), { recursive: true });
            fs.writeFileSync(objectFile, '[held_token]\niop1=Track\n[charged_token]\niop1=Track\n');
            fs.writeFileSync(
                path.join(path.dirname(objectFile), 'viking.npc'),
                '[quarry]\nname=Quarry\n[hidden_marker]\nname=Marker\n',
            );
        }
        run(content);
    } finally {
        fs.rmSync(content, { recursive: true, force: true });
    }
}

withContent(DIRECTION_SCRIPT, (content) => {
    const facts = extractDirectionSeek(content);
    assert.ok(facts);
    assert.equal(facts.held, 'held_token');
    assert.equal(facts.op, 'Track');
    assert.equal(facts.npc, 'quarry');
    assert.equal(facts.found_message, 'The quarry appears.');
    assert.equal(facts.reveal_distance, 6);
    assert.equal(facts.lifetime_ticks, 700);
    assert.equal(facts.placement_radius, 12);
    assert.deepEqual(facts.directions, [
        { message: 'Beacon -1,1', dx: -1, dz: 1 },
        { message: 'Beacon -1,-1', dx: -1, dz: -1 },
        { message: 'Beacon 1,1', dx: 1, dz: 1 },
        { message: 'Beacon 1,-1', dx: 1, dz: -1 },
        { message: 'Beacon 1,0', dx: 1, dz: 0 },
        { message: 'Beacon -1,0', dx: -1, dz: 0 },
        { message: 'Beacon 0,-1', dx: 0, dz: -1 },
        { message: 'Beacon 0,1', dx: 0, dz: 1 },
    ]);
    assert.deepEqual(facts.spawn_centres, [
        [67, 132, 0],
        [68, 133, 0],
        [69, 134, 0],
        [70, 135, 0],
    ], 'only random(4) case assignments are centres, not the initial $coord value');
});

withContent(null, (content) => {
    assert.equal(extractDirectionSeek(content), undefined, 'a revision without this script has no direction-seek family');
});

withContent(DIRECTION_SCRIPT, (content) => {
    const config = path.join(content, 'scripts/quests/quest_viking/configs');
    const unpack = path.join(content, 'scripts/_unpack/377');
    fs.mkdirSync(unpack, { recursive: true });
    for (const extension of ['obj', 'npc']) {
        fs.renameSync(path.join(config, `viking.${extension}`), path.join(unpack, `all.${extension}`));
    }
    assert.equal(extractDirectionSeek(content)?.op, 'Track', 'config aliases may live in unpacked revision files');
    fs.writeFileSync(path.join(config, 'duplicate.obj'), '[held_token]\niop1=Locate\n');
    assert.throws(() => extractDirectionSeek(content), /expected one \[held_token\] config, found 2/);
});

withContent(DIRECTION_SCRIPT.replace('else if ($delta_x > 0)', 'else if ($delta_x = 0)'), (content) => {
    assert.throws(() => extractDirectionSeek(content), /unsupported direction comparison/);
});
