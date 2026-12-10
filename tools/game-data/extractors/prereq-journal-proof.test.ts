import assert from 'node:assert/strict';
import { parseBody, type Node } from './gathering-rs2.ts';
import { boundedJournalRange, proveJournalStageKey, switchIntAsIf } from './prereq-journal-proof.ts';
import { stripComments } from './gathering-content.ts';

const constants = new Map<string, number>();
const needles = ['priest', 'drezel'];

function parsed(lines: string[]): Node[] {
    return parseBody(lines.map((text, index) => ({ line: index + 1, text })));
}

function cited(lines: string[]): Set<number> {
    return new Set(lines.map((_, index) => index + 1));
}

const ladder = [
    'if (%progress <= 8) {',
    '    def_string $page = "A different page";',
    '    ~quest_journal("Priest", $page);',
    '} else if (%progress >= 10 & %progress <= 59) {',
    '    def_string $page = "Another different page";',
    '    ~quest_journal("Priest", $page);',
    '} else {',
    '    def_string $page = "@red@Priest|Drezel needs advice";',
    '    ~quest_journal("Priest", $page);',
    '}',
];

for (const domain of [{ min: 0, max: 61 }, { min: 5, max: 61 }, { min: 8, max: 61 }]) {
    assert.deepEqual(boundedJournalRange(parsed(ladder), 'progress', constants, domain, cited(ladder), needles), { min: 9, max: 61 });
}
assert.notDeepEqual(
    boundedJournalRange(parsed(ladder), 'progress', constants, { min: 0, max: 61 }, cited(ladder), needles),
    { min: 61, max: 61 },
);

assert.equal(boundedJournalRange(parsed(ladder), 'progress', constants, null, cited(ladder), needles), null);

const missingGuardCitation = cited(ladder);
missingGuardCitation.delete(1);
assert.equal(boundedJournalRange(parsed(ladder), 'progress', constants, { min: 0, max: 61 }, missingGuardCitation, needles), null);
const missingStatementCitation = cited(ladder);
missingStatementCitation.delete(8);
assert.equal(boundedJournalRange(parsed(ladder), 'progress', constants, { min: 0, max: 61 }, missingStatementCitation, needles), null);

const unknownGuard = parsed([
    'if (%progress = ^missing) {',
    '    def_string $page = "Priest Drezel";',
    '    ~quest_journal("Priest", $page);',
    '} else {',
    '    def_string $page = "Other";',
    '    ~quest_journal("Priest", $page);',
    '}',
]);
assert.equal(boundedJournalRange(unknownGuard, 'progress', constants, { min: 0, max: 61 }, cited([
    'if (%progress = ^missing) {',
    '    def_string $page = "Priest Drezel";',
    '    ~quest_journal("Priest", $page);',
    '} else {',
    '    def_string $page = "Other";',
    '    ~quest_journal("Priest", $page);',
    '}',
]), needles), null);

const opaqueConditionBranch = [
    'def_string $page;',
    'if (%progress >= 10) {',
    '    if (~obj_gettotal(item) > 0) {',
    '        $page = "Priest Drezel";',
    '    } else {',
    '        $page = "Other";',
    '    }',
    '} else {',
    '    $page = "Other";',
    '}',
    '~quest_journal("Priest", $page);',
];
const opaqueConditionRange = boundedJournalRange(
    parsed(opaqueConditionBranch),
    'progress',
    constants,
    { min: 0, max: 61 },
    cited(opaqueConditionBranch),
    needles,
);
assert.deepEqual(opaqueConditionRange, { min: 10, max: 61 });
assert.deepEqual(
    proveJournalStageKey(
        parsed(opaqueConditionBranch),
        'progress',
        constants,
        { min: 0, max: 61 },
        cited(opaqueConditionBranch),
        'priestperil',
        'priestperil:10',
        needles,
        [],
    ),
    { stage: 'priestperil:10', all: needles, any: [], minimum: 10 },
    'an opaque non-varp side condition explores both branches without narrowing the stage domain',
);
assert.deepEqual(
    proveJournalStageKey(
        parsed(opaqueConditionBranch),
        'progress',
        constants,
        { min: 0, max: 61 },
        cited(opaqueConditionBranch),
        'priestperil',
        'priestperil:10',
        [],
        ['Priest', 'Drezel'],
    ),
    { stage: 'priestperil:10', all: [], any: ['priest', 'drezel'], minimum: 10 },
    'every any alternative independently satisfies the lower bound',
);
const unknownCallBranch = opaqueConditionBranch.map((line) =>
    line.replace('~obj_gettotal(item)', '~reset_progress()'),
);
assert.equal(
    boundedJournalRange(
        parsed(unknownCallBranch),
        'progress',
        constants,
        { min: 0, max: 61 },
        cited(unknownCallBranch),
        needles,
    ),
    null,
    'unknown side calls are not assumed read-only',
);

const inventoryConditionBranch = [
    'def_string $page;',
    'if (%progress >= 10) {',
    '    if (inv_total(inv, item) > 0) {',
    '        if (%progress <= 19) {',
    '            $page = "Other";',
    '        } else {',
    '            $page = "Priest Drezel";',
    '        }',
    '    } else {',
    '        if (%progress >= 20) {',
    '            $page = "Other";',
    '        } else {',
    '            $page = "Priest Drezel";',
    '        }',
    '    }',
    '} else {',
    '    $page = "Other";',
    '}',
    '~quest_journal("Priest", $page);',
];
assert.deepEqual(
    boundedJournalRange(
        parsed(inventoryConditionBranch),
        'progress',
        constants,
        { min: 0, max: 61 },
        cited(inventoryConditionBranch),
        needles,
    ),
    { min: 10, max: 61 },
    'inventory true and false paths widen the union to the guarded stage bounds without narrowing it',
);
for (const unsupportedGuard of [
    'inv_total(bank, item) > 0',
    'inv_total(inv, item) >= 1',
    'inv_total(inv, item) + 1 > 0',
    'unknown_inventory_total(inv, item) > 0',
]) {
    const unsupportedInventoryBranch = inventoryConditionBranch.map((line) =>
        line.replace('inv_total(inv, item) > 0', unsupportedGuard),
    );
    assert.equal(
        boundedJournalRange(
            parsed(unsupportedInventoryBranch),
            'progress',
            constants,
            { min: 0, max: 61 },
            cited(unsupportedInventoryBranch),
            needles,
        ),
        null,
        `${unsupportedGuard} is not a proven read-only side guard`,
    );
}



const opaqueBranch = [
    'if (%progress = 0) {',
    '    def_string $page = "Priest Drezel";',
    '    ~quest_journal("Priest", $page);',
    '} else {',
    '    $page = %dynamic;',
    '    ~quest_journal("Priest", $page);',
    '}',
];
assert.equal(boundedJournalRange(parsed(opaqueBranch), 'progress', constants, { min: 0, max: 61 }, cited(opaqueBranch), needles), null);
const earlyReturn = [
    'def_string $page = "Priest Drezel";',
    '~quest_journal("Priest", $page);',
    'return;',
    'def_string $later = "Other";',
    '~quest_journal("Priest", $later);',
];
assert.deepEqual(
    boundedJournalRange(
        parsed(earlyReturn),
        'progress',
        constants,
        { min: 0, max: 61 },
        cited(earlyReturn),
        needles,
    ),
    { min: 0, max: 61 },
    'return stops interpretation after one journal emission',
);
const constantTitle = [
    'def_string $title = "Priest";',
    'def_string $page = "Priest Drezel";',
    '~quest_journal($title, $page);',
];
assert.deepEqual(
    boundedJournalRange(
        parsed(constantTitle),
        'progress',
        constants,
        { min: 0, max: 61 },
        cited(constantTitle),
        needles,
    ),
    { min: 0, max: 61 },
    'a constant local journal title is resolved before the page emission',
);
const defaultStringAppend = [
    'def_string $page;',
    'def_string $title = "Priest";',
    'if (%progress < 10) {',
    '    $page = append($page, "Other");',
    '    ~quest_journal($title, $page);',
    '    return;',
    '}',
    '$page = append($page, "Priest Drezel");',
    '~quest_journal($title, $page);',
];
assert.deepEqual(
    boundedJournalRange(
        parsed(defaultStringAppend),
        'progress',
        constants,
        { min: 0, max: 61 },
        cited(defaultStringAppend),
        needles,
    ),
    { min: 10, max: 61 },
    'an uninitialized string local reads as empty before append, as in the Ikov journal',
);
const sparseWriterJournal = [
    'def_string $page = "Other";',
    'if (%progress > 0) {',
    '    $page = "Priest Drezel";',
    '}',
    '~quest_journal("Priest", $page);',
];
assert.equal(
    proveJournalStageKey(
        parsed(sparseWriterJournal), 'progress', constants, { min: 0, max: 20 },
        cited(sparseWriterJournal), 'priestperil', 'priestperil:10', needles, [],
    ),
    null,
    'a hull that includes possible values below the key cannot prove it',
);
assert.deepEqual(
    proveJournalStageKey(
        parsed(sparseWriterJournal), 'progress', constants,
        [{ min: 0, max: 0 }, { min: 10, max: 10 }, { min: 20, max: 20 }],
        cited(sparseWriterJournal), 'priestperil', 'priestperil:10', needles, [],
    ),
    { stage: 'priestperil:10', all: needles, any: [], minimum: 10 },
    'every value written by content is checked without adding unwritten gap values',
);
const missingTitle = [
    'def_string $title;',
    'def_string $page = "Priest Drezel";',
    '~quest_journal($title, $page);',
];
assert.equal(
    boundedJournalRange(parsed(missingTitle), 'progress', constants, { min: 0, max: 61 }, cited(missingTitle), needles),
    null,
    'an unresolved title local cannot prove journal content',
);



const loop = [
    'while (%progress < 1) {',
    '    def_string $page = "Priest Drezel";',
    '    ~quest_journal("Priest", $page);',
    '}',
];
assert.equal(boundedJournalRange(parsed(loop), 'progress', constants, { min: 0, max: 61 }, cited(loop), needles), null);

const varpWrite = ['%progress = 1;'];
assert.equal(boundedJournalRange(parsed(varpWrite), 'progress', constants, { min: 0, max: 61 }, cited(varpWrite), needles), null);

const splitNeedles = [
    'if (%progress = 0) {',
    '    def_string $page = "Priest";',
    '    ~quest_journal("Priest", $page);',
    '} else {',
    '    def_string $page = "Drezel";',
    '    ~quest_journal("Priest", $page);',
    '}',
];
assert.equal(boundedJournalRange(parsed(splitNeedles), 'progress', constants, { min: 0, max: 61 }, cited(splitNeedles), needles), null);

const interpolatedLiteralPrograms = [
    [
        'if (%progress = 0) {',
        '    def_string $page = "<displayname>";',
        '    ~quest_journal("Priest", $page);',
        '} else {',
        '    def_string $page = "Priest Drezel";',
        '    ~quest_journal("Priest", $page);',
        '}',
    ],
    [
        'def_string $page = "safe";',
        'if (%progress = 0) {',
        '    $page = "<displayname>";',
        '    ~quest_journal("Priest", $page);',
        '} else {',
        '    $page = "Priest Drezel";',
        '    ~quest_journal("Priest", $page);',
        '}',
    ],
    [
        'def_string $page = "safe";',
        'if (%progress = 0) {',
        '    $page = append($page, "<displayname>");',
        '    ~quest_journal("Priest", $page);',
        '} else {',
        '    $page = "Priest Drezel";',
        '    ~quest_journal("Priest", $page);',
        '}',
    ],
    [
        'def_string $page = "Priest Drezel";',
        'if (%progress = 0) {',
        '    ~quest_journal("<displayname>", $page);',
        '} else {',
        '    ~quest_journal("Priest", $page);',
        '}',
    ],
];
for (const lines of interpolatedLiteralPrograms) {
    assert.equal(
        boundedJournalRange(parsed(lines), 'progress', constants, { min: 1, max: 61 }, cited(lines), needles),
        null,
    );
}

const commented = [
    'def_string $page = "/* literal */ // literal"; // removed',
    '/* removed',
    '   removed */',
    '~quest_journal("Title", $page);',
].join('\n');
const uncommented = stripComments(commented);
assert.equal(uncommented.split('\n').length, commented.split('\n').length);
assert.ok(uncommented.includes('"/* literal */ // literal"'));
assert.ok(!uncommented.includes('removed'));
assert.deepEqual(
    boundedJournalRange(parsed(uncommented.split('\n')), 'progress', constants, { min: 0, max: 61 }, cited(commented.split('\n')), ['/* literal */ // literal']),
    { min: 0, max: 61 },
);
const escaped = [
    'def_string $page = "Priest\\nDrezel";',
    '~quest_journal("Priest", $page);',
];
assert.equal(boundedJournalRange(parsed(escaped), 'progress', constants, { min: 0, max: 61 }, cited(escaped), needles), null);
assert.deepEqual(
    proveJournalStageKey(
        parsed(ladder),
        'progress',
        constants,
        { min: 0, max: 61 },
        cited(ladder),
        'priestperil',
        'priestperil:9',
        ['@red@Priest', 'Drezel'],
        [],
    ),
    { stage: 'priestperil:9', all: ['priest', 'drezel'], any: [], minimum: 9 },
);
assert.equal(
    proveJournalStageKey(
        parsed(ladder),
        'progress',
        constants,
        { min: 0, max: 61 },
        cited(ladder),
        'priestperil',
        'priestperil:10',
        needles,
        [],
    ),
    null,
    'a stage label above the lowest matching content value is not a lower bound',
);
assert.equal(
    proveJournalStageKey(
        parsed(ladder),
        'progress',
        constants,
        { min: 0, max: 61 },
        cited(ladder),
        'priestperil',
        'anotherquest:9',
        needles,
        [],
    ),
    null,
);
assert.equal(
    proveJournalStageKey(
        parsed(loop),
        'progress',
        constants,
        { min: 0, max: 61 },
        cited(loop),
        'priestperil',
        'priestperil:1',
        needles,
        [],
    ),
    null,
    'unsupported journal control flow does not produce a proof',
);

// switch_int journals (quest_mcannon/scripts/mcannon_journal.rs2:4-89): the rewrite must keep RuneScript's
// first-match, no-fall-through semantics and refuse every shape it does not cover.
function body(lines: string[]) {
    return lines.map((text, index) => ({ line: index + 1, text }));
}
const cannonConstants = new Map([['tasked_railings', 1], ['tasked_tower', 2], ['found_cave', 3], ['complete', 11]]);
const cannon = [
    'def_string $text;',
    'switch_int(%cannon) {',
    '    case ^tasked_railings :',
    '        if (getbit_range(%cannonmulti, 5, 10) = 63) {',
    '            $text = "I should report back";',
    '        } else {',
    '            $text = "Fix the broken railings";',
    '        }',
    '    case ^tasked_tower :',
    '        if (inv_total(inv, remains) > 0) {',
    '            $text = "I went to the watchtower where I found some dwarf|remains.";',
    '        } else {',
    '            $text = "The Commander has asked me to check up on his guards";',
    '        }',
    '    case ^found_cave, ^complete :',
    '        $text = "He sent me to find the goblin base.";',
    '}',
    '~quest_journal("Cannon", $text);',
];
const rewritten = switchIntAsIf(body(cannon));
assert.ok(rewritten !== null, 'a journal switch with standalone case lines is rewritten');
assert.deepEqual(rewritten.map((line) => line.line), cannon.map((_, index) => index + 1), 'the rewrite keeps every line');
const cannonNodes = parseBody(rewritten);
const cannonLines = cited(cannon);
const cannonDomain = { min: 0, max: 11 };
assert.deepEqual(
    boundedJournalRange(cannonNodes, 'cannon', cannonConstants, cannonDomain, cannonLines, ['check up on his guards']),
    { min: 2, max: 2 },
    'a getbit_range or inventory guard on another variable widens the branches without losing the stage',
);
assert.deepEqual(
    boundedJournalRange(cannonNodes, 'cannon', cannonConstants, cannonDomain, cannonLines, ['goblin base']),
    { min: 3, max: 11 },
    'a multi-label case matches each of its values; the values between them name no case and show no page',
);
assert.deepEqual(
    proveJournalStageKey(cannonNodes, 'cannon', cannonConstants, cannonDomain, cannonLines, 'cannon', 'cannon:2', [], [
        'the commander has asked me to check up on his guards',
        'i went to the watchtower where i found some dwarf',
    ]),
    {
        stage: 'cannon:2',
        all: [],
        any: ['the commander has asked me to check up on his guards', 'i went to the watchtower where i found some dwarf'],
        minimum: 2,
    },
);
assert.equal(
    boundedJournalRange(
        parseBody(switchIntAsIf(body(cannon.map((line) => line.replace('%cannonmulti', '%cannon'))))!),
        'cannon', cannonConstants, cannonDomain, cannonLines, ['check up on his guards'],
    ),
    null,
    'a getbit_range guard over the signal itself stays unsupported',
);
const refused: [string, string[]][] = [
    ['a statement before the first case', ['switch_int(%cannon) {', '    $text = "x";', '    case ^tasked_tower :', '}']],
    ['a case after default', ['switch_int(%cannon) {', '    case ^tasked_tower :', '    case default :', '    case ^found_cave :', '}']],
    ['default as the first case', ['switch_int(%cannon) {', '    case default :', '        $text = "x";', '}']],
    ['a case label that is not a constant', ['switch_int(%cannon) {', '    case ~stage :', '}']],
    ['a case body on its label line', ['switch_int(%cannon) {', '    case ^tasked_tower : $text = "x";', '}']],
    ['a switch that never closes', ['switch_int(%cannon) {', '    case ^tasked_tower :', '        $text = "x";']],
    ['another switch kind', ['switch_component(%cannon) {', '    case ^tasked_tower :', '}']],
];
for (const [shape, lines] of refused) {
    assert.equal(switchIntAsIf(body(lines)), null, `${shape} is refused`);
}
assert.deepEqual(switchIntAsIf(body(ladder)), body(ladder), 'a journal without a switch is unchanged');
