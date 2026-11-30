import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { deriveJournalRows, matches, normalizeJournalText } from './journal-rules.ts';

const writtenStages = [0, 10, 20, 30, 40].map((stage) => ({ min: stage, max: stage }));

function content(journal: string[], constants: string[]) {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'journal-rules-'));
    fs.mkdirSync(path.join(root, 'scripts/q'), { recursive: true });
    fs.writeFileSync(path.join(root, 'scripts/q/q.constant'), constants.join('\n'));
    fs.writeFileSync(path.join(root, 'scripts/q/q_journal.rs2'), journal.join('\n'));
    return root;
}

const facts = { id: 'demo', varp: 'demo', complete: 40, journal_script: 'scripts/q/q_journal.rs2' };
const constants = ['^demo_start = 0', '^demo_a = 10', '^demo_b = 20', '^demo_c = 30'];

// Cumulative pages: each stage restates the earlier stages in the past tense. Stage 20 repeats its own
// line word for word at stage 30, so no line is unique to stage 20.
const journal = [
    '[if_button,questlist:demo]',
    'def_string $x;',
    'if (%demo = ^demo_start) {',
    '    $x = append($x, "@dre@Start the demo at the hut.");',
    '    ~quest_journal("Demo", $x);',
    '    return;',
    '}',
    'if (%demo = ^demo_a) {',
    '    $x = append($x, "@dre@Fetch the first widget|from the shed.");',
    '    ~quest_journal("Demo", $x);',
    '    return;',
    '}',
    '$x = append($x, "@str@I fetched the first widget.|");',
    'if (%demo = ^demo_b) {',
    '    $x = append($x, "@dre@Take it to the mayor.");',
    '    ~quest_journal("Demo", $x);',
    '    return;',
    '}',
    '$x = append($x, "@str@Take it to the mayor.|");',
    'if (%demo = ^demo_c) {',
    '    if (inv_total(inv, coins) > 0) {',
    '        $x = append($x, "@dre@Spend the coins.");',
    '    } else {',
    '        $x = append($x, "@dre@Find some coins.");',
    '    }',
    '    ~quest_journal("Demo", $x);',
    '    return;',
    '}',
    '$x = append($x, "@dre@QUEST COMPLETE!");',
    '~quest_journal("Demo", $x);',
];

const forwarded: { min: number; max: number }[] = [];
const root = content(journal, constants);
try {
    const rows = deriveJournalRows(root, facts, writtenStages, (proves) => {
        forwarded.push(proves);
        return { min: proves.min, max: 40 };
    });
    assert.deepEqual(forwarded, [0, 10, 20, 30, 40].map((stage) => ({ min: stage, max: stage })));
    // One row covers every stage: even stage 20, whose line stage 30 restates word for word, is told apart.
    assert.equal(rows.length, 1);
    assert.deepEqual(rows[0].establishes.values, { min: 0, max: 40 });
    assert.match(rows[0].source, /^scripts\/q\/q_journal\.rs2:\d+-\d+$/);
    assert.equal(rows[0].reviewed_writes.length, 0);
    assert.deepEqual(
        rows[0].rules.map((rule) => rule.proves.min),
        [0, 10, 20, 30, 30, 40],
        'one rule per stage page variant (stage 30 shows two pages)',
    );
    assert.equal(rows[0].after.length, 5);
    assert.ok(rows[0].rules.every((rule) => rule.source === rows[0].source));
    // Evidence older than a freshness floor can only have advanced.
    assert.deepEqual(rows[0].after.find((after) => after.proves.min === 10)?.after, { min: 10, max: 40 });
    const stage20 = rows[0].rules.find((rule) => rule.proves.min === 20)!;
    assert.deepEqual([...stage20.none].sort(), ['find some coins.', 'quest complete!', 'spend the coins.']);

    // Every page matches exactly one rule, and it is the rule of its own stage.
    const pages: [number, string][] = [
        [0, 'Start the demo at the hut.'],
        [10, 'Fetch the first widget|from the shed.'],
        [20, 'I fetched the first widget.|Take it to the mayor.'],
        [30, 'I fetched the first widget.|Take it to the mayor.|Spend the coins.'],
        [30, 'I fetched the first widget.|Take it to the mayor.|Find some coins.'],
        [40, 'I fetched the first widget.|Take it to the mayor.|QUEST COMPLETE!'],
    ];
    for (const [stage, page] of pages) {
        const text = normalizeJournalText(page);
        const matched = rows[0].rules.filter((rule) => matches(rule, text));
        assert.deepEqual(matched.map((rule) => rule.proves.min), [stage], `stage ${stage}: ${page}`);
    }
} finally {
    fs.rmSync(root, { recursive: true, force: true });
}

// A construct the interpreter does not run is a decode error, never a skipped line.
const unsupported = content(
    [
        '[if_button,questlist:demo]',
        'def_string $x;',
        'p_delay(1);',
        '$x = append($x, "A page.");',
        '~quest_journal("Demo", $x);',
    ],
    constants,
);
try {
    assert.throws(() => deriveJournalRows(unsupported, facts, writtenStages), /unsupported statement p_delay\(1\)/);
} finally {
    fs.rmSync(unsupported, { recursive: true, force: true });
}

// A condition on the stage varp that is not a comparison is a decode error too.
const oddCondition = content(
    [
        '[if_button,questlist:demo]',
        'def_string $x;',
        'if (calc(%demo + 1) = 3) {',
        '    $x = append($x, "A page.");',
        '}',
        '~quest_journal("Demo", $x);',
    ],
    constants,
);
try {
    assert.throws(() => deriveJournalRows(oddCondition, facts, writtenStages), /unsupported stage condition/);
} finally {
    fs.rmSync(oddCondition, { recursive: true, force: true });
}

// An unrelated conjunct remains unknown when the stage test holds: neither page is discarded.
const mixedCondition = content(
    journal.map((line) => line.replace('if (inv_total(inv, coins) > 0)', 'if (%demo = ^demo_c & inv_total(inv, coins) > 0)')),
    constants,
);
try {
    const rows = deriveJournalRows(mixedCondition, facts, writtenStages);
    assert.equal(rows[0].rules.filter((rule) => rule.proves.min === 30).length, 2);
    for (const ending of ['Spend the coins.', 'Find some coins.']) {
        const page = normalizeJournalText(`I fetched the first widget.|Take it to the mayor.|${ending}`);
        assert.deepEqual(rows[0].rules.filter((rule) => matches(rule, page)).map((rule) => rule.proves.min), [30]);
    }
} finally {
    fs.rmSync(mixedCondition, { recursive: true, force: true });
}

// Writer values not named by the journal are still rivals: their shared completed-looking page cannot prove 40.
const wholeDomain = content(journal, constants);
try {
    const rows = deriveJournalRows(wholeDomain, facts, [{ min: 0, max: 40 }]);
    const page = normalizeJournalText('I fetched the first widget.|Take it to the mayor.|QUEST COMPLETE!');
    assert.ok(rows[0].rules.every((rule) => !matches(rule, page)));
    assert.throws(() => deriveJournalRows(wholeDomain, facts, null), /unknown writer domain/);
    assert.throws(() => deriveJournalRows(wholeDomain, facts, [{ min: 0, max: 4096 }]), /writer domain exceeds analysis limit/);
} finally {
    fs.rmSync(wholeDomain, { recursive: true, force: true });
}
