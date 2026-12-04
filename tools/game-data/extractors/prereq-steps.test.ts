import assert from 'node:assert/strict';
import { extractQuestIdentityFacts } from './quests.ts';
import { assertPrereqStepFacts, deriveStageJournals, extractPrereqStepsFacts, loadPrereqCrossingProjection } from './prereq-steps.ts';
import { revisions } from '../generate.ts';

const content = revisions.find((spec) => spec.revision === 289)!.content;
const facts = extractPrereqStepsFacts(289);
const quests = extractQuestIdentityFacts(content, 289);
assertPrereqStepFacts(content, facts, quests.rows);

// The Grand Tree journal row is derived from its journal script, so the Tree Gnome gate's stage windows (80 cannot
// leave, 90 cannot enter) can be proved from the page. Stage 80 and stage 90 each get their own exact rule.
const derived = deriveStageJournals(content, quests.rows);
assert.deepEqual(derived.map((journal) => journal.id), ['grandtree:journal']);
assert.deepEqual(derived[0].establishes, { quest: 'grandtree', signal: 'grandtree', values: { min: 0, max: 160 } });
for (const stage of [80, 90]) {
    assert.equal(derived[0].rules.filter((rule) => rule.proves.min === stage && rule.proves.max === stage).length, 1, `stage ${stage}`);
}
assert.ok(derived[0].rules.every((rule) => rule.source.startsWith('scripts/quests/quest_grandtree/scripts/grandtree_journal.rs2:')));
assert.throws(() => deriveStageJournals(content, quests.rows.filter((row) => row.id !== 'grandtree')), /no journal script/);
assertPrereqStepFacts(content, facts, quests.rows, derived);

assert.deepEqual(facts.rows.map((row) => row.id), ['priestperil:drezel-advice', 'druidspirit:drezel-start']);
assert.deepEqual(facts.journals.map((journal) => journal.id), [
    'blackarmgang:phoenixgang-stage',
    'hero:phoenixgang-stage',
    'priestperil:mausoleum-progress',
]);
assert.deepEqual(facts.journals[0].establishes.values, { min: 10, max: 10 });
assert.equal(facts.journals[0].establishes.quest, 'blackarmgang');
assert.deepEqual(facts.journals[0].rules.map((rule) => rule.proves), [
    { min: 10, max: 10 },
    { min: 0, max: 8 },
]);
assert.deepEqual(facts.journals[1].establishes.values, { min: 3, max: 15 });
assert.deepEqual(facts.journals[1].rules[0].proves, { min: 3, max: 13 });
assert.deepEqual(quests.rows.find((row) => row.id === 'priestperil')!.stage_domain, { min: 0, max: 61 });
assert.deepEqual(facts.journals[2].establishes.values, { min: 9, max: 61 });
assert.deepEqual(facts.journals[2].rules[0].proves, { min: 9, max: 61 });
assert.deepEqual(facts.journals[2].rules.map((rule) => rule.proves), [
    { min: 9, max: 61 },
    { min: 5, max: 5 },
    { min: 6, max: 6 },
    { min: 7, max: 7 },
    { min: 8, max: 8 },
    { min: 10, max: 59 },
]);
assert.deepEqual(facts.journals[2].after, [
    { proves: { min: 9, max: 61 }, after: { min: 9, max: 61 } },
    { proves: { min: 5, max: 5 }, after: { min: 5, max: 61 } },
    { proves: { min: 6, max: 6 }, after: { min: 6, max: 61 } },
    { proves: { min: 7, max: 7 }, after: { min: 7, max: 61 } },
    { proves: { min: 8, max: 8 }, after: { min: 8, max: 61 } },
    { proves: { min: 10, max: 59 }, after: { min: 10, max: 61 } },
]);
assert.equal(quests.rows.find((row) => row.id === 'priestperil')!.transmission, 'not_transmitted');
assert.deepEqual(quests.rows.find((row) => row.id === 'druidspirit')!.stage_domain, { min: 0, max: 110 });
assert.equal(quests.rows.find((row) => row.id === 'druidspirit')!.transmission, 'not_transmitted');
// Completion is 60, but scripts/areas/area_mausoleum/scripts/drezel.rs2:147
// writes priestperil_access_holy_barrier=61 after completion. Colour cannot
// select between those stages; the explicit observation windows below still can.
assert.equal(quests.rows.find((row) => row.id === 'priestperil')!.colour_authoritative, false);
// Keep the positive control: quest_druidspirit/scripts/quest_druidspirit.rs2:422
// writes completion=110; its earlier-stage writers remain guarded.
assert.equal(quests.rows.find((row) => row.id === 'druidspirit')!.colour_authoritative, true);
assert.deepEqual(facts.rows[0].after, [
    { proves: { min: 61, max: 61 }, after: { min: 61, max: 61 } },
    { proves: { min: 60, max: 61 }, after: { min: 60, max: 61 } },
    { proves: { min: 60, max: 60 }, after: { min: 60, max: 61 } },
    { proves: { min: 0, max: 59 }, after: { min: 0, max: 61 } },
]);
assert.deepEqual(facts.rows[1].after, [
    { proves: { min: 5, max: 5 }, after: { min: 5, max: 110 } },
    { proves: { min: 1, max: 110 }, after: { min: 1, max: 110 } },
    { proves: { min: 5, max: 10 }, after: { min: 5, max: 110 } },
    { proves: { min: 0, max: 0 }, after: { min: 0, max: 110 } },
]);

// Every generated coordinate derives from the CLI shared pack projection: the
// test asserts pack agreement here, never authored constants. at stays the loc
// anchor while the required takeoff carries the exact legal stand.
const projection = loadPrereqCrossingProjection(289);
assert.ok(projection && projection.entries.length > 0, '289 requires a nonempty pack projection');
const legalIdentities = new Set(projection.entries
    .filter((entry) => entry.standable && entry.admissible
        && [3443, 3506, 3507].includes(entry.crossing.loc_id)
        && entry.crossing.option === 1 && entry.crossing.kind === 'door')
    .map((entry) => JSON.stringify(entry.crossing)));
const factIdentities = facts.rows.flatMap((row) => row.crossings.map((entry) => JSON.stringify(entry.crossing)));
assert.deepEqual(new Set(factIdentities), legalIdentities);
for (const row of facts.rows) for (const entry of row.crossings) {
    assert.deepEqual(entry.pass.landing, entry.crossing.to);
    assert.equal(typeof entry.crossing.takeoff.x, 'number');
}
const barrier = facts.rows[0];
assert.ok(barrier.crossings.length >= 1, 'A1 emits every distinct legal takeoff from the pack');
assert.ok(barrier.crossings.every((entry) =>
    entry.crossing.loc_id === 3443 && entry.crossing.option === 1 && entry.crossing.kind === 'door'));
assert.equal(new Set(barrier.crossings.map((entry) => JSON.stringify(entry.crossing.takeoff))).size, barrier.crossings.length);
const doors = facts.rows[1];
assert.equal(doors.crossings.length, 4);
assert.deepEqual(doors.crossings.map((entry) => entry.crossing.loc_id), [3507, 3506, 3507, 3506]);
assert.deepEqual(doors.crossings.map((entry) => entry.delay.ticks), [2, 2, 0, 0]);
