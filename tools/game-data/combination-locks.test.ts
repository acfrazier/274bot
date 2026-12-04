import assert from 'node:assert/strict';
import { extractCombinationLocks } from './extractors/combination-locks.ts';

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
