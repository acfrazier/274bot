import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { extractCombinationLocks, normalisePage } from './extractors/combination-locks.ts';

// A small content tree with the two lock shapes the real scripts use: a fixed combination (the totem door) and
// a riddle door. The wheel has four letters so the fixture stays short; the extractor reads the wheel from content.
const PACK = [
    '10=fixed_lock',
    ...Array.from({ length: 20 }, (_, index) => `${11 + index}=fixed_lock:com_${index}`),
    '40=riddle_lock',
    ...Array.from({ length: 20 }, (_, index) => `${41 + index}=riddle_lock:com_${index}`),
].join('\n');

const ENUM = '[alphabet]\ninputtype=int\noutputtype=string\nval=0,A\nval=1,B\nval=2,C\nval=3,D\n';

function arrows(name: string, label: string) {
    // dial n: down is com_(2n+1), up is com_(2n+2); confirm is com_11; text is com_12..com_15
    return [1, 2, 3, 4].flatMap((dial) => [
        `[if_button,${name}:com_${dial * 2 + 1}] @${label}(${dial}, -1);`,
        `[if_button,${name}:com_${dial * 2 + 2}] @${label}(${dial}, 1);`,
    ]).join('\n');
}

function dialLabel(name: string, label: string, getter: string, wheel: string) {
    return `[label,${label}](int $lock_index, int $change)
def_int $current_stage = ~${getter}($lock_index);
def_int $stage = ~${wheel}($current_stage, $change);
switch_int($lock_index) {
    case 1 : if_settext(${name}:com_12, enum(int, string, alphabet, $stage));
    case 2 : if_settext(${name}:com_13, enum(int, string, alphabet, $stage));
    case 3 : if_settext(${name}:com_14, enum(int, string, alphabet, $stage));
    case 4 : if_settext(${name}:com_15, enum(int, string, alphabet, $stage));
}
`;
}

const WHEEL = `[proc,wheel](int $current, int $change)(int)
def_int $stage = calc($current + $change);
if($stage > 3) {
    $stage = 0;
} else if ($stage < 0) {
    $stage = 3;
}
return ($stage);
`;

function fixedScript(tuple = '1 & ~fixed_get(2) = 2 & ~fixed_get(3) = 3 & ~fixed_get(4) = 0') {
    return `[oploc1,fixed_door]
if(testbit(%flags, 0) = ^false) {
    if_openmain(fixed_lock);
    return;
}
[if_button,fixed_lock:com_11]
if_close;
if(testbit(%flags, 0) = ^false) {
    if(~fixed_get(1) = ${tuple}) {
        mes("The lock clicks!");
        return;
    }
    mes("No click.");
    return;
}
${arrows('fixed_lock', 'fixed_combo')}
[proc,fixed_get](int $i)(int)
return (getbit_range(%flags, $i, $i));
${WHEEL}
${dialLabel('fixed_lock', 'fixed_combo', 'fixed_get', 'wheel')}`;
}

function riddleScript(options: { switchExpr?: string; optionText?: string; pageTwo?: string } = {}) {
    const expr = 'getbit_range(%bits, ^start, ^end)';
    return `[oploc1,riddle_door]
~mesbox("A lock.");
switch_int(~p_choice3_header("${options.optionText ?? 'Read it'}", 1, "Try it", 2, "Leave", 3, "What now?")) {
    case 1 : @read_riddle;
    case 2 : @enter_riddle;
    case 3 : mes("Later.");
}
[label,read_riddle]
switch_int(${options.switchExpr ?? expr}) {
    case 0 :
        ~mesbox("My first is in sun,|my second is in sea.");
        ~mesbox("My whole is warm.||What am I?");
    case 1 :
        ~mesbox("My first is in moon.|My second is in lake.");
        ~mesbox("${options.pageTwo ?? 'My whole is cold.|What am I?'}");
}
@enter_riddle;
[label,enter_riddle]
if_openmain(riddle_lock);
[if_button,riddle_lock:com_11]
if_close;
def_int $solved = ^false;
def_int $riddle_id = ${expr};
if($riddle_id = 0) {
    if(~riddle_get(1) = 0 & ~riddle_get(2) = 1 & ~riddle_get(3) = 2 & ~riddle_get(4) = 3) {
        $solved = ^true;
    }
} else if($riddle_id = 1) {
    if(~riddle_get(1) = 3 & ~riddle_get(2) = 2 & ~riddle_get(3) = 1 & ~riddle_get(4) = 0) {
        $solved = ^true;
    }
}
if($solved = ^true) {
    mes("Solved.");
} else mes("Failed.");
${arrows('riddle_lock', 'riddle_combo')}
[proc,riddle_get](int $i)(int)
return (getbit_range(%temp, $i, $i));
${dialLabel('riddle_lock', 'riddle_combo', 'riddle_get', 'wheel')}`;
}

// The mesbox page proc and its interfaces: every page carries one pause button, whose text the client reads back.
const MESBOX_PROC = `[proc,.mesbox_page](int $page)
def_interface $interface = null;
if ($lines = 1) {
    $interface = message1;
} else if ($lines = 2) {
    $interface = message2;
}
.if_openchat($interface);
`;

function messageInterface(lines: number, label = 'Click here to continue') {
    return Array.from({ length: lines }, (_, index) => `[com_${index}]\ntype=text\ntext=Line${index + 1}\n`).join('\n')
        + `\n[com_${lines}]\ntype=text\nbuttontype=pause\ntext=${label}\n`;
}

function fixture(mutate: (files: Map<string, string>) => void = () => {}) {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'combination-locks-'));
    const files = new Map<string, string>([
        ['pack/interface.pack', `${PACK}\n`],
        ['scripts/q/configs/alphabet.enum', ENUM],
        ['scripts/q/scripts/fixed.rs2', fixedScript()],
        ['scripts/q/scripts/riddle.rs2', riddleScript()],
        ['scripts/c/scripts/chat.rs2', MESBOX_PROC],
        ['scripts/c/interfaces/message1.if', messageInterface(1)],
        ['scripts/c/interfaces/message2.if', messageInterface(2)],
    ]);
    mutate(files);
    for (const [relative, text] of files) {
        const file = path.join(root, relative);
        fs.mkdirSync(path.dirname(file), { recursive: true });
        fs.writeFileSync(file, text);
    }
    return root;
}

function extract(mutate?: (files: Map<string, string>) => void) {
    const root = fixture(mutate);
    try {
        return extractCombinationLocks(root);
    } finally {
        fs.rmSync(root, { recursive: true, force: true });
    }
}

// Both shapes are read, with ids from the interface pack and every combination from the confirm script.
{
    const facts = extract();
    assert.deepEqual(facts.locks.map((lock) => lock.interface), ['fixed_lock', 'riddle_lock']);
    const [fixed, riddle] = facts.locks;
    assert.equal(fixed.interface_id, 10);
    assert.deepEqual(fixed.dial_text, [23, 24, 25, 26], 'text components are the ones the dial label sets');
    assert.deepEqual(fixed.dial_down, [14, 16, 18, 20], 'change -1 is down');
    assert.deepEqual(fixed.dial_up, [15, 17, 19, 21], 'change +1 is up');
    assert.equal(fixed.confirm, 22);
    assert.deepEqual(fixed.alphabet, ['A', 'B', 'C', 'D']);
    assert.equal(fixed.solved_message, 'The lock clicks!');
    assert.equal(fixed.failed_message, 'No click.');
    assert.equal(fixed.read_option, null);
    assert.equal(fixed.intro_page, null);
    assert.equal(fixed.continue_label, 'Click here to continue', 'the pause button of the mesbox pages');
    assert.equal(facts.locks[1].continue_label, 'Click here to continue');
    assert.deepEqual(fixed.answers, [{ riddle: null, pages: [], dials: [1, 2, 3, 0] }]);

    assert.equal(riddle.interface_id, 40);
    assert.deepEqual(riddle.dial_text, [53, 54, 55, 56]);
    assert.deepEqual(riddle.dial_down, [44, 46, 48, 50]);
    assert.deepEqual(riddle.dial_up, [45, 47, 49, 51]);
    assert.equal(riddle.confirm, 52);
    assert.equal(riddle.solved_message, 'Solved.');
    assert.equal(riddle.failed_message, 'Failed.');
    assert.equal(riddle.read_option, 'Read it');
    assert.equal(riddle.intro_page, 'A lock.', 'the page the door shows just before its menu');
    assert.deepEqual(riddle.answers, [
        { riddle: 0, pages: ['My first is in sun,|my second is in sea.', 'My whole is warm.||What am I?'], dials: [0, 1, 2, 3] },
        { riddle: 1, pages: ['My first is in moon.|My second is in lake.', 'My whole is cold.|What am I?'], dials: [3, 2, 1, 0] },
    ]);
    assert.ok(riddle.source.every((span) => /^scripts\/q\/scripts\/riddle\.rs2:\d+-\d+$/.test(span)));
}

assert.equal(normalisePage('a|b||c  d\n e'), 'a b c d e');

const refused: [string, (files: Map<string, string>) => void, RegExp][] = [
    ['a combination value outside the alphabet', (files) => files.set('scripts/q/scripts/fixed.rs2', fixedScript('1 & ~fixed_get(2) = 2 & ~fixed_get(3) = 3 & ~fixed_get(4) = 4')), /outside the alphabet/],
    ['a fixed lock whose confirm tests another getter', (files) => files.set('scripts/q/scripts/fixed.rs2', files.get('scripts/q/scripts/fixed.rs2')!.replace('if(~fixed_get(1)', 'if(~other_get(1)')), /accepts no combination/],
    ['a riddle text switched on another expression', (files) => files.set('scripts/q/scripts/riddle.rs2', riddleScript({ switchExpr: 'getbit_range(%bits, ^start, ^other)' })), /one switch on the riddle expression/],
    ['a combination for a riddle with no text', (files) => files.set('scripts/q/scripts/riddle.rs2', files.get('scripts/q/scripts/riddle.rs2')!.replace(/    case 1 :\n[^\n]*\n[^\n]*\n/, '')), /different riddles/],
    ['two riddles showing one page', (files) => files.set('scripts/q/scripts/riddle.rs2', riddleScript({ pageTwo: 'My whole is warm.||What am I?' })), /show the same page/],
    ['no menu option that runs the riddle label', (files) => files.set('scripts/q/scripts/riddle.rs2', files.get('scripts/q/scripts/riddle.rs2')!.replace('case 1 : @read_riddle;', 'case 1 : @enter_riddle;')), /menu option that runs read_riddle/],
    ['a riddle label that does not end by opening the lock', (files) => files.set('scripts/q/scripts/riddle.rs2', files.get('scripts/q/scripts/riddle.rs2')!.replace('@enter_riddle;\n[label,enter_riddle]', '[label,enter_riddle]')), /does not end by opening riddle_lock/],
    ['a riddle menu that does not follow a mesbox', (files) => files.set('scripts/q/scripts/riddle.rs2', files.get('scripts/q/scripts/riddle.rs2')!.replace('~mesbox("A lock.");\n', '')), /does not follow a mesbox/],
    ['mesbox interfaces that disagree on the pause label', (files) => files.set('scripts/c/interfaces/message2.if', messageInterface(2, 'Press on')), /disagree on the pause label/],
    ['a mesbox page with no pause button', (files) => files.set('scripts/c/interfaces/message2.if', '[com_0]\ntype=text\ntext=Line1\n'), /no single pause button/],
    ['no mesbox page proc', (files) => files.set('scripts/c/scripts/chat.rs2', '[proc,other]\nreturn;\n'), /expected one \[proc,\.mesbox_page\]/],
    ['a wheel of another size', (files) => files.set('scripts/q/scripts/fixed.rs2', files.get('scripts/q/scripts/fixed.rs2')!.replace('$stage > 3', '$stage > 4')), /not a 4-letter wheel/],
    ['a confirm script with no failure message', (files) => files.set('scripts/q/scripts/riddle.rs2', files.get('scripts/q/scripts/riddle.rs2')!.replace('} else mes("Failed.");', '}')), /one success and one failure message/],
    ['no script that opens the fixed lock', (files) => files.set('scripts/q/scripts/fixed.rs2', files.get('scripts/q/scripts/fixed.rs2')!.replace('if_openmain(fixed_lock);', 'if_close;')), /opens fixed_lock/],
    ['an alias missing from the interface pack', (files) => files.set('pack/interface.pack', files.get('pack/interface.pack')!.replace('22=fixed_lock:com_11\n', '')), /missing or invalid interface alias/],
    ['two alphabets', (files) => files.set('scripts/q/configs/other.enum', ENUM), /expected one enum alphabet/],
    ['a letter row out of order', (files) => files.set('scripts/q/configs/alphabet.enum', ENUM.replace('val=2,C', 'val=3,C')), /is not the next letter/],
    ['no lock interface at all', (files) => { files.set('scripts/q/scripts/fixed.rs2', '[proc,nothing]\nreturn;\n'); files.set('scripts/q/scripts/riddle.rs2', '[proc,nothing2]\nreturn;\n'); }, /no four-dial lock interface/],
];
for (const [name, mutate, reason] of refused) {
    assert.throws(() => extract(mutate), reason, name);
}

// The real content, when a content root is given: every lock reads, and no riddle page names two riddles.
for (const variable of ['GAME_DATA_274_CONTENT', 'GAME_DATA_289_CONTENT']) {
    const content = process.env[variable];
    if (!content) continue;
    const facts = extractCombinationLocks(content);
    assert.deepEqual(facts.locks.map((lock) => lock.interface), ['combolockdoor', 'tribal_door2'], variable);
    for (const lock of facts.locks) {
        assert.equal(lock.alphabet.length, 26, `${variable}: ${lock.interface} wheel`);
        for (const answer of lock.answers) {
            assert.equal(answer.dials.length, 4);
            assert.ok(answer.dials.every((value) => value >= 0 && value < lock.alphabet.length));
        }
    }
    const riddles = facts.locks.find((lock) => lock.interface === 'combolockdoor')!;
    assert.ok(riddles.continue_label.length > 0);
    assert.ok(riddles.read_option && riddles.answers.length > 1 && riddles.answers.every((answer) => answer.riddle !== null && answer.pages.length > 0), variable);
    const fixed = facts.locks.find((lock) => lock.interface === 'tribal_door2')!;
    assert.equal(fixed.read_option, null);
    assert.equal(fixed.intro_page, null);
    assert.equal(fixed.continue_label, 'Click here to continue', 'the pause button of the mesbox pages');
    assert.equal(facts.locks[1].continue_label, 'Click here to continue');
    assert.equal(fixed.answers.length, 1);
}

console.log('combination_locks extractor regressions passed');
