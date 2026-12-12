import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { extractCrossingDialogues } from './crossing-dialogues.ts';
import { analyzeHandler, buildIndex, runHandler } from './dialogue-analysis.ts';
import { parseTree } from './rs2-tree.ts';

// A toy content tree: the dialogue procs a real tree defines (each opens a chat interface), a proc that moves the
// player, and the loc handlers. Names and texts are the fixture's own.
const files: Record<string, string> = {
    'pack/loc.pack': [
        '10=toll_gate', '11=sealed_door', '12=chatty_door', '13=odd_door', '14=looping_door', '15=plain_door',
        '16=deep_door', '17=later_door', '18=crate_door', '19=empty_door', '20=reread_door', '21=moved_door', '22=story_door',
        '23=guarded_door', '24=latch_door', '25=returning_door', '26=either_door', '27=unconditional_door', '28=rewrite_door',
        '29=screen_gate_left', '30=screen_gate_right', '31=screen_gate_override', '32=chance_cart', '33=silent_cart',
    ].join('\n') + '\n',
    'pack/npc.pack': '5=keeper\n',
    'scripts/general/chat.constant': '^pass_spoken = 3\n^false = 0\n',
    'scripts/general/chat.rs2': `
[proc,p_choice2](string $string1, int $ret1, string $string2, int $ret2)(int)
if_openchat(multi2);
p_pausebutton;
return($ret1);


[proc,p_choice2_header](string $string1, int $ret1, string $string2, int $ret2, string $headertext)(int)
if_openchat(multi2);
p_pausebutton;
return($ret1);

[proc,mesbox](string $string)
if_openchat(message1);
p_pausebutton;
[proc,chatnpc_page](string $string)
if_setnpchead(npcchat1:com_0, npc);
if_openchat(npcchat1);

[proc,chatnpc](string $string)
~chatnpc_page($string);
p_pausebutton;

[proc,chatplayer](string $string)
if_setplayerhead(chatplayer1:com_0);
if_openchat(chatplayer1);
p_pausebutton;

[proc,open_gate]
p_teleport(movecoord(coord, 0, 0, 2));
p_delay(0);
`,
    'scripts/gates/gate.rs2': `
[oploc1,toll_gate]
if (%gate_pass = ^pass_spoken & coordz(coord) < coordz(loc_coord)) {
    ~chatnpc("<p,neutral>Halt."); // blocks: no answer clears it
    return;
}
if (%gate_talk = 0 & coordz(coord) < coordz(loc_coord) & npc_find(coord, keeper, 4, 0) = true) {
    @keeper_asks;
}
~open_gate;

[label,keeper_asks]
if (loc_find(0_1_1_1_1, crate) = true) {
    loc_change(crate_open, 100);
}
~chatnpc("<p,quiz>Will you carry|this crate?");
switch_int(~p_choice2("No, sorry.", 1, "@gre@Yes.", 2)) {
    case 1 :
        %gate_talk = 1;
        ~chatplayer("<p,neutral>No, sorry.");
    case 2 :
        %gate_talk = 2;
        ~chatplayer("<p,happy>Yes.");
        p_delay(0);
        ~chatnpc("<p,happy>Thanks!");
}

[opnpc1,keeper]
if (%gate_talk = 1) {
    ~chatnpc("<p,sad>You could have helped.");
}

[oploc1,sealed_door]
if (%seal = 0 & coordx(coord) < coordx(loc_coord)) {
    ~chatnpc("<p,angry>Go away.");
    def_int $answer = ~p_choice2("Please?", 1, "Fine.", 2);
    if ($answer = 1) {
        ~chatnpc("<p,angry>No.");
    }
    return;
}

[oploc1,chatty_door]
if (%chatty = 0) {
    ~chatnpc("<p,happy>Welcome!");
    %chatty = 1;
}
~open_gate;

[oploc1,odd_door]
if (%odd = 0) {
    ~chatnpc(calc(1 + 2));
    %odd = 1;
    return;
}

[oploc1,looping_door]
if (%loop = 0) {
    while (%loop < 3) {
        ~chatnpc("<p,happy>Again.");
        %loop = calc(%loop + 1);
    }
    return;
}

[oploc1,plain_door]
~open_gate;

// A later condition the row cannot state: the accepted path passes it after the first page.
[oploc1,deep_door]
if (%deep = 0) {
    ~chatnpc("<p,neutral>Prove yourself.");
    if (stat_base(strength) < 31) {
        ~chatnpc("<p,sad>Not strong enough.");
        return;
    }
    %deep = 1;
    ~chatnpc("<p,happy>Welcome.");
    return;
}
~open_gate;

// A later condition the row can state: it is carried into the answer.
[oploc1,later_door]
if (%later = 0) {
    ~chatnpc("<p,neutral>Show me your rank.");
    if (%later_rank >= 2) {
        %later = 1;
        ~chatnpc("<p,happy>Good.");
        return;
    }
    ~chatnpc("<p,sad>No.");
    return;
}
~open_gate;

// A state change the analysis does not model (an npc is added, then found), and a click that never crosses.
[oploc1,crate_door]
if (%crate = 1) {
    if (npc_find(coord, keeper, 14, 0) = true) {
        mes("You search the crate but find nothing.");
    } else {
        npc_add(0_40_153_11_59, keeper, 120);
        if (npc_find(coord, keeper, 14, 0) = true) {
            @crate_rescue;
        }
    }
} else {
    mes("It is empty.");
}

[label,crate_rescue]
~chatnpc("<p,happy>Thank you!");
%crate = 2;

// The arm switches itself off, but the next click does no crossing work.
[oploc1,empty_door]
if (%empty = 1) {
    ~chatnpc("<p,happy>Hooray!");
    %empty = 2;
    return;
}
mes("It is empty.");

// A condition read after the path wrote its variable is decided by the written value.
[oploc1,reread_door]
if (%reread = 0) {
    %reread = 1;
    if (%reread = 1) {
        ~chatnpc("<p,happy>Hello.");
        %reread = 2;
        return;
    }
}
~open_gate;

// The dialogue itself moves the player: later conditions on the player's side are not the first state.
[oploc1,moved_door]
if (%moved = 0) {
    p_teleport(movecoord(coord, 0, 0, 1));
    if (coordz(coord) < coordz(loc_coord)) {
        ~chatnpc("<p,happy>South.");
        %moved = 1;
        return;
    }
}
~open_gate;

// A move between the pages is the story, not the crossing: the next click crosses.
[oploc1,story_door]
if (%story = 0) {
    ~chatnpc("<p,happy>Follow me.");
    p_teleport(movecoord(coord, 0, 0, 1));
    ~chatnpc("<p,happy>Here we are.");
    %story = 1;
    return;
}
~open_gate;
`,
    'scripts/gates/procs.rs2': `
[proc,guarded_move]
if (stat_base(prayer) >= 31) {
    p_teleport(movecoord(coord, 0, 0, 2));
}

[proc,early_return_move]
if (%blocked = 1) {
    return;
}
p_teleport(movecoord(coord, 0, 0, 2));

[proc,either_move]
if (stat_base(prayer) >= 31) {
    p_teleport(movecoord(coord, 0, 0, 2));
} else {
    p_telejump(movecoord(coord, 0, 0, 2));
}

[proc,overwrite_latch]
%latch = 2;

[proc,set_latch]
%rewrite = 5;
`,
    'scripts/gates/probes.rs2': `
// The next click's crossing work is a proc that moves only behind a condition it does not interpret.
[oploc1,guarded_door]
if (%guarded_entry = 0) {
    ~chatnpc("<p,neutral>Hello.");
    %guarded_entry = 1;
    return;
}
~guarded_move;

// The same, with an early return before the move.
[oploc1,returning_door]
if (%returning_entry = 0) {
    ~chatnpc("<p,neutral>Hello.");
    %returning_entry = 1;
    return;
}
~early_return_move;

// Control: every way through the proc moves, so the next click crosses.
[oploc1,either_door]
if (%either_entry = 0) {
    ~chatnpc("<p,neutral>Hello.");
    %either_entry = 1;
    return;
}
~either_move;

[oploc1,unconditional_door]
if (%unconditional_entry = 0) {
    ~chatnpc("<p,neutral>Hello.");
    %unconditional_entry = 1;
    return;
}
~open_gate;

// A proc the analysis does not interpret overwrites the latch, then the latch is tested.
[oploc1,latch_door]
if (%latch_entry = 0) {
    ~chatnpc("<p,neutral>Hello.");
    %latch = 1;
    ~overwrite_latch;
    if (%latch = 1) {
        %latch_entry = 1;
        ~chatnpc("<p,happy>Welcome.");
        return;
    }
    return;
}
~open_gate;

// Control: an interpreted write after the opaque one sets the value again, so the test is decided.
[oploc1,rewrite_door]
if (%rewrite_entry = 0) {
    ~chatnpc("<p,neutral>Hello.");
    ~set_latch;
    %rewrite = 1;
    if (%rewrite = 1) {
        %rewrite_entry = 1;
        ~chatnpc("<p,happy>Welcome.");
        return;
    }
    return;
}
~open_gate;
`,
    'scripts/gates/screen.loc': `
[screen_gate_left]
category=screen_gate
[screen_gate_right]
category=screen_gate
[screen_gate_override]
category=screen_gate
`,
    'scripts/gates/screen.rs2': `
[oploc1,_screen_gate]
if (map_members = ^false) {
    return;
}
if (~check_axis(coord, loc_coord, loc_angle) = false) {
    if (%screening >= 20 & %screening < 24 & npc_find(coord, keeper, 2, 0) = true) {
        ~chatnpc("<p,neutral>Inspection.");
        if_close;
        mes("The keeper checks your bag.");
        p_delay(3);
        if (inv_total(inv, vial) > 0) {
            mes("The keeper takes the vial.");
            inv_del(inv, vial, 1);
            p_delay(3);
        }
        ~chatnpc("<p,neutral>You may pass.");
        if_close;
        p_teleport(movecoord(coord, 1, 0, 0));
        return;
    }
}
~open_gate;

[oploc1,screen_gate_override]
~open_gate;

[oploc2,chance_cart]
~mesbox("Inspecting the cart.");
def_int $op = ~p_choice2_header("Ride it.", 1, "Leave it.", 2, "Enter the cart?");
if ($op = 2) {
    mes("You step back.");
    return;
}
if (inv_total(inv, heavy_crate) > 0) {
    ~mesbox("Too bulky.");
    return;
}
if (stat_random(agility, 100, 250) = false) {
    mes("You slip off the rim.");
    ~damage_self(2);
    return;
}
if (%cart_quest = 17) %cart_quest = 18;
if (loc_coord = 0_51_147_39_9) {
    p_teleport(0_51_147_55_23);
    ~mesbox("You arrive in the upper room.");
} else {
    p_teleport(0_51_147_38_9);
    ~mesbox("You arrive in the lower room.");
}

[oploc2,silent_cart]
~mesbox("Inspecting the cart.");
def_int $op = ~p_choice2_header("Ride it.", 1, "Leave it.", 2, "Enter the cart?");
if ($op = 2) {
    return;
}
if (stat_random(agility, 100, 250) = false) {
    ~damage_self(2);
    return;
}
p_teleport(0_51_147_55_23);
`,
};

const root = fs.mkdtempSync(path.join(os.tmpdir(), 'crossing-dialogues-'));
try {
    for (const [relative, text] of Object.entries(files)) {
        fs.mkdirSync(path.dirname(path.join(root, relative)), { recursive: true });
        fs.writeFileSync(path.join(root, relative), text);
    }
    const index = buildIndex(root);
    const handler = (name: string) => index.blocks.find((block) => block.kind === 'oploc1' && block.name === name)!;

    // The page and choice procs are read from the content: a proc that opens a chat interface.
    assert.deepEqual(index.dialogue.get('chatnpc'), { kind: 'page', textArg: 0, speaker: 'npc' });
    assert.deepEqual(index.dialogue.get('chatplayer'), { kind: 'page', textArg: 0, speaker: 'player' });
    assert.deepEqual(index.dialogue.get('p_choice2'), { kind: 'choice', options: 2 });

    // A dialogue that lets the crossing happen on the next click, and one that never does.
    const arms = analyzeHandler(index, handler('toll_gate'));
    assert.deepEqual(arms.map((arm) => arm.answers.length), [0, 2], 'the first arm only talks; the second has both answers');
    assert.equal(arms[0].arm, 'scripts/gates/gate.rs2:3-6');
    const consent = arms[1];
    assert.equal(consent.arm, 'scripts/gates/gate.rs2:7-9');
    assert.deepEqual(consent.when, [
        { kind: 'varp', name: 'gate_talk', op: '=', value: 0 },
        { kind: 'side', axis: 'z', op: '<' },
        { kind: 'npc_near', npc: 'keeper', radius: 4 },
    ]);
    assert.deepEqual(consent.unless, [[
        { kind: 'varp', name: 'gate_pass', op: '=', value: 3 },
        { kind: 'side', axis: 'z', op: '<' },
    ]]);

    // Finding 1: no ranking. Both answers stay, each with its interpreted effect, in the order the content offers them.
    assert.deepEqual(consent.answers.map((answer) => answer.then), ['click_again', 'click_again']);
    assert.deepEqual(consent.answers.map((answer) => answer.writes.map((write) => [write.varp, write.value])), [[['gate_talk', 1]], [['gate_talk', 2]]]);
    assert.deepEqual(consent.answers.map((answer) => {
        const choice = answer.steps.find((step) => step.kind === 'choice');
        return choice && choice.kind === 'choice' ? [choice.options, choice.pick] : null;
    }), [[['No, sorry.', 'Yes.'], 0], [['No, sorry.', 'Yes.'], 1]]);
    assert.deepEqual(
        consent.answers.map((answer) => answer.steps.map((step) => (step.kind === 'page' ? step.page.lines.join('/') : 'choice'))),
        [['Will you carry/this crate?', 'choice', 'No, sorry.'], ['Will you carry/this crate?', 'choice', 'Yes.', 'Thanks!']],
    );
    assert.deepEqual(consent.answers.map((answer) => [answer.when, answer.unless]), [[[], []], [[], []]], 'no later conditions');

    // No answer switches the sealed door's guard off: the next click plays the dialogue again.
    assert.deepEqual(analyzeHandler(index, handler('sealed_door')).map((arm) => arm.answers.length), [0]);

    // The same click crosses.
    assert.deepEqual(analyzeHandler(index, handler('chatty_door')).map((arm) => arm.answers.map((answer) => answer.then)), [['crosses']]);

    assert.deepEqual(analyzeHandler(index, handler('plain_door')), []);

    // Finding 3, one direction: switching the arm off is not a crossing. The next click of this handler only prints.
    assert.deepEqual(analyzeHandler(index, handler('empty_door')).map((arm) => arm.answers.length), [0], 'the guard is off, nothing moves');
    // The other direction: the same shape with the crossing work on the next click is an answer (`later_door`, below).

    // Unsupported constructs on a dialogue path are decode errors with file:line.
    assert.throws(() => analyzeHandler(index, handler('odd_door')), /^Error: scripts\/gates\/gate\.rs2:\d+: the text of chatnpc is not a string literal$/);
    assert.throws(() => analyzeHandler(index, handler('looping_door')), /^Error: scripts\/gates\/gate\.rs2:\d+: loops are not supported$/);

    // Finding 3, one direction: a state change the analysis does not model. The crate adds an npc and then looks
    // for it; the two finds are facts at different times, so the handler is rejected, not emitted.
    assert.throws(
        () => analyzeHandler(index, handler('crate_door')),
        /^Error: scripts\/gates\/gate\.rs2:\d+: npc_find\(coord, keeper, 14, 0\) is tested after scripts\/gates\/gate\.rs2:\d+ changed it, which this analysis does not model$/,
    );
    // The other direction: an effect that changes none of the tested facts does not reject (toll_gate's loc_change
    // runs before its dialogue and the arm above is still analysed), and a write is a modelled effect: the
    // condition after it is decided by the written value and is not a fact about the first state.
    const reread = runHandler(index, handler('reread_door')).find((path) => path.first)!;
    assert.deepEqual(reread.requires, [{ kind: 'varp', name: 'reread', op: '=', value: 0 }]);
    assert.deepEqual(analyzeHandler(index, handler('reread_door')).map((arm) => arm.answers.map((answer) => answer.then)), [['click_again']]);
    // The player's position changed by the handler's own move command is not the first state either.
    assert.throws(() => analyzeHandler(index, handler('moved_door')), /^Error: scripts\/gates\/gate\.rs2:\d+: the player's z side of the loc is tested after scripts\/gates\/gate\.rs2:\d+ changed it/);

    // Finding 2: a later condition the row can state is carried into the answer; one it cannot is an error.
    const later = analyzeHandler(index, handler('later_door'));
    assert.deepEqual(later.map((arm) => arm.answers.map((answer) => [answer.then, answer.when, answer.unless])), [[[
        'click_again',
        [{ kind: 'varp', name: 'later_rank', op: '>=', value: 2 }],
        [],
    ]]], 'the refusing branch is no answer; the accepting branch carries its condition');
    const deep = analyzeHandler(index, handler('deep_door'));
    assert.deepEqual(deep.map((arm) => arm.answers.map((answer) => answer.unless.map((group) => group.map((atom) => atom.kind)))), [[[['unknown']]]],
        'the analysis keeps the condition on the accepted path');

    // Both same-click and next-click dialogues are retained, including category handlers.
    const { rows, rejected } = extractCrossingDialogues(root, index);
    assert.deepEqual(rows.map((entry) => [entry.loc, entry.loc_id, entry.op, entry.answers.map((answer) => answer.then)]), [
        ['toll_gate', 10, 1, ['click_again', 'click_again']],
        ['chatty_door', 12, 1, ['crosses']],
        ['later_door', 17, 1, ['click_again']],
        ['reread_door', 20, 1, ['click_again']],
        ['story_door', 22, 1, ['click_again']],
        ['either_door', 26, 1, ['click_again']],
        ['unconditional_door', 27, 1, ['click_again']],
        ['rewrite_door', 28, 1, ['click_again']],
        ['screen_gate_left', 29, 1, ['crosses']],
        ['screen_gate_right', 30, 1, ['crosses']],
        ['chance_cart', 32, 2, ['crosses']],
    ].sort((a, b) => (a[1] as number) - (b[1] as number)));
    const cart = rows.find((entry) => entry.loc === 'chance_cart')!;
    assert.deepEqual(cart.when, []);
    assert.deepEqual(cart.answers[0].retry, {
        failure_messages: ['You slip off the rim.'],
        failure_damage: 2,
        source: 'scripts/gates/screen.rs2:39',
    });
    assert.ok(!rows.some((entry) => entry.loc === 'silent_cart'), 'a chance failure arm without a chat message is not emitted');
    const toll = rows.find((entry) => entry.loc === 'toll_gate')!;
    assert.deepEqual(toll.when.at(-1), { npc_near: { npc: 'keeper', npc_id: 5, radius: 4 } });
    assert.deepEqual(toll.answers.map((answer) => answer.writes), [
        [{ varp: 'gate_talk', value: 1, source: 'scripts/gates/gate.rs2:19' }],
        [{ varp: 'gate_talk', value: 2, source: 'scripts/gates/gate.rs2:22' }],
    ]);
    const screening = rows.filter((entry) => entry.loc.startsWith('screen_gate'));
    assert.equal(screening.length, 2, 'a named handler overrides the category handler for that loc and op');
    for (const entry of screening) {
        assert.deepEqual(entry.when, [
            { axis_match: { matches: false } },
            { varp: { name: 'screening', op: '>=', value: 20 } },
            { varp: { name: 'screening', op: '<', value: 24 } },
            { npc_near: { npc: 'keeper', npc_id: 5, radius: 2 } },
        ]);
        assert.deepEqual(entry.unless, [[{ membership: { members: false } }]]);
        assert.deepEqual(entry.answers[0].steps.map((step) =>
            'page' in step ? step.page.lines : []), [['Inspection.'], ['You may pass.']]);
        assert.deepEqual(entry.answers[0].writes, []);
    }
    assert.deepEqual(rows.find((entry) => entry.loc === 'later_door')!.answers[0].when, [{ varp: { name: 'later_rank', op: '>=', value: 2 } }]);
    assert.deepEqual(rejected.map((entry) => entry.handler), [
        'oploc1,odd_door', 'oploc1,looping_door', 'oploc1,deep_door', 'oploc1,crate_door', 'oploc1,moved_door',
        'oploc1,guarded_door', 'oploc1,returning_door', 'oploc1,latch_door',
    ]);
    assert.deepEqual(rejected.slice(0, 3).map((entry) => entry.reason), [
        'the text of chatnpc is not a string literal', 'loops are not supported', 'unsupported condition stat_base(strength) < 31',
    ]);
    assert.match(rejected[0].at, /^scripts\/gates\/gate\.rs2:\d+$/);
    assert.match(rejected[2].at, /^scripts\/gates\/gate\.rs2:\d+$/, 'the condition the row cannot state is named with file:line');
    assert.match(rejected[3].reason, /^npc_find\(coord, keeper, 14, 0\) is tested after /);

    // R2.1: a move in a called proc is a proof only when every way through the proc reaches it. A move behind a
    // condition, or past an early return, rejects the handler with the file:line of that guard; the controls (a
    // proc that moves unconditionally, and one that moves on both branches) emit.
    const guardedAt = (name: string) => rejected.find((entry) => entry.handler === `oploc1,${name}`)!;
    assert.equal(guardedAt('guarded_door').at, 'scripts/gates/procs.rs2:3');
    assert.match(guardedAt('guarded_door').reason, /^the move in proc guarded_move depends on a condition this analysis does not interpret$/);
    assert.equal(guardedAt('returning_door').at, 'scripts/gates/procs.rs2:8');
    assert.ok(!rejected.some((entry) => ['either_door', 'unconditional_door'].includes(entry.handler.replace('oploc1,', ''))));

    // R2.2: a proc the analysis does not interpret overwrites a variable the path wrote; the later test of that
    // variable is not decided by the old value. An interpreted write after it decides the test again.
    assert.equal(guardedAt('latch_door').at, 'scripts/gates/probes.rs2:43');
    assert.match(guardedAt('latch_door').reason, /^%latch = 1 is tested after scripts\/gates\/probes\.rs2:42 changed it, which this analysis does not model$/);

    // Finding 1: another script reading an answer's value changes nothing. The generator has no preference.
    fs.writeFileSync(path.join(root, 'scripts/gates/reader.rs2'), '[opnpc2,keeper]\nif (%gate_talk = 2) {\n    ~chatnpc("<p,happy>Thank you.");\n}\n');
    const again = buildIndex(root);
    const unchanged = analyzeHandler(again, again.blocks.find((block) => block.name === 'toll_gate')!).find((arm) => arm.answers.length > 0)!;
    assert.deepEqual(unchanged.answers.map((answer) => answer.writes.map((write) => write.value)), [[1], [2]]);
} finally {
    fs.rmSync(root, { recursive: true, force: true });
}

// The statement tree keeps a switch whole and reports unbalanced input with file:line.
const tree = parseTree('t.rs2', [
    { line: 1, text: 'switch_int($a) {' },
    { line: 2, text: '    case 1, ^two : %x = 1;' },
    { line: 3, text: '    case default : return;' },
    { line: 4, text: '}' },
    { line: 5, text: 'if ($a = 1) { return; } else if ($a = 2) %y = 2; else { %y = 3; }' },
    { line: 6, text: 'mes("done;");' },
]);
assert.deepEqual(tree.map((node) => node.kind), ['switch', 'if', 'stmt']);
assert.deepEqual(tree[0].kind === 'switch' ? tree[0].cases.map((entry) => entry.labels) : null, [['1', '^two'], ['default']]);
assert.deepEqual(tree[2], { kind: 'stmt', text: 'mes("done;")', line: 6 });
assert.throws(() => parseTree('t.rs2', [{ line: 7, text: 'if ($a = 1) {' }]), /^Error: t\.rs2:7: unbalanced \{$/);
assert.throws(() => parseTree('t.rs2', [{ line: 8, text: '%x = 1' }]), /^Error: t\.rs2:8: statement without ";"$/);

console.log('crossing dialogue analysis passed');
