import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { revisions } from '../generate.ts';
import { captureProgressWriterDomains, extractQuestIdentityFacts, questIdentityAnalysisFiles } from './quests.ts';
import { integer } from './common.ts';
import { parseRs2Blocks, stripComments } from './gathering-content.ts';
import { parseBody } from './gathering-rs2.ts';
import { proveJournalStageKey, switchIntAsIf, type JournalStageKeyProof } from './prereq-journal-proof.ts';

type GuideRule = { stage: string; all?: string[]; any?: string[] };
type Guide = { id: string; roles?: { progress?: { rules?: GuideRule[] } }[] };
type JournalRow = {
    id: string;
    component: string;
    varp: string;
    stage_domain: { min: number; max: number } | null;
    journal_script: string | null;
    journal_stage_keys: JournalStageKeyProof[];
};

function progressConstants(content: string): Map<string, number> {
    const values = new Map<string, number | null>();
    for (const file of questIdentityAnalysisFiles(content)) {
        if (!file.endsWith('.constant')) continue;
        for (const raw of fs.readFileSync(path.join(content, file), 'utf8').split(/\r?\n/)) {
            const match = /^\^([A-Za-z0-9_]+)\s*=\s*(-?\d+)\s*(?:\/\/.*)?$/.exec(raw.trim());
            if (!match) continue;
            const value = integer(match[2], `^${match[1]}`);
            if (!values.has(match[1])) values.set(match[1], value);
            else if (values.get(match[1]) !== value) values.set(match[1], null);
        }
    }
    const resolved = new Map<string, number>();
    for (const [name, value] of values) {
        if (value !== null) resolved.set(name, value);
    }
    return resolved;
}

function normalizeNeedle(value: string) {
    return value
        .replace(/@[A-Za-z0-9_]+@/g, '')
        .replace(/\|/g, ' ')
        .replace(/\s+/g, ' ')
        .trim()
        .toLowerCase();
}

function journalProgram(content: string, row: JournalRow) {
    if (row.journal_script === null || row.stage_domain === null) return null;
    const text = stripComments(fs.readFileSync(path.join(content, row.journal_script), 'utf8'));
    const blocks = parseRs2Blocks(row.journal_script, text).filter(
        (block) => block.kind === 'if_button' && block.name === `questlist:${row.component}`,
    );
    if (blocks.length !== 1) return null;
    try {
        const block = switchIntAsIf(blocks[0].body);
        if (block === null) return null;
        return {
            nodes: parseBody(block),
            citedLines: new Set(block.map((line) => line.line)),
        };
    } catch {
        return null;
    }
}


const content = revisions.find((revision) => revision.revision === 289)!.content;
const repository = path.resolve(import.meta.dirname, '../../..');
const guidesDirectory = path.join(repository, 'crates/script/paths/289');
const writerDomains = captureProgressWriterDomains(content);
const rows = extractQuestIdentityFacts(content, 289, writerDomains).rows as JournalRow[];
const rowsById = new Map(rows.map((row) => [row.id, row]));
const constants = progressConstants(content);
const expected = new Map<string, JournalStageKeyProof[]>();
let numericRules = 0;
let contentProvedRules = 0;
let rejectedRules = 0;

for (const name of fs
    .readdirSync(guidesDirectory)
    .filter((file) => file.endsWith('.json') && file !== 'index.json')) {
    const guide = JSON.parse(fs.readFileSync(path.join(guidesDirectory, name), 'utf8')) as Guide;
    const row = rowsById.get(guide.id);
    const program = row === undefined ? null : journalProgram(content, row);
    const proofs = expected.get(guide.id) ?? [];
    expected.set(guide.id, proofs);
    for (const rule of (guide.roles ?? []).flatMap((role) => role.progress?.rules ?? [])) {
        const match = /^([^:]+):([0-9]+)$/.exec(rule.stage);
        if (match === null) continue;
        numericRules += 1;
        const proof = row && program
            ? proveJournalStageKey(
                program.nodes,
                row.varp,
                constants,
                writerDomains.values(row.varp),
                program.citedLines,
                guide.id,
                rule.stage,
                rule.all ?? [],
                rule.any ?? [],
            )
            : null;
        const identity = JSON.stringify([
            rule.stage,
            (rule.all ?? []).map(normalizeNeedle),
            (rule.any ?? []).map(normalizeNeedle),
        ]);
        if (proof === null) {
            rejectedRules += 1;
            assert.equal(
                row !== undefined
                    && row.journal_stage_keys.some((candidate) =>
                        JSON.stringify([candidate.stage, candidate.all, candidate.any]) === identity,
                    ),
                false,
                `${name}:${rule.stage} must not emit an unproved key`,
            );
        } else {
            contentProvedRules += 1;
            proofs.push(proof);
        }
    }
}

assert.ok(numericRules > 0, 'the bundled guides contain numeric stage keys');
assert.ok(contentProvedRules > 0, 'supported numeric guide rules receive content proofs');
assert.ok(rejectedRules > 0, 'unproved or unsupported numeric guide rules are refused');
for (const row of rows) {
    const expectedRows = [...(expected.get(row.id) ?? [])].sort((left, right) =>
        JSON.stringify(left).localeCompare(JSON.stringify(right)),
    );
    const actualRows = [...row.journal_stage_keys].sort((left, right) =>
        JSON.stringify(left).localeCompare(JSON.stringify(right)),
    );
    assert.deepEqual(actualRows, expectedRows, `${row.id} generated journal-key proofs`);
}
const ikov = rowsById.get('ikov');
assert.ok(
    ikov?.journal_stage_keys.some((proof) => proof.stage === 'ikov:10' && proof.minimum >= 10),
    'Ikov stage 10 has a journal-derived lower bound despite its later opaque side condition',
);

const biohazard = rowsById.get('biohazard');
const biohazardStage12 = biohazard?.journal_stage_keys.find((proof) => proof.stage === 'biohazard:12');
assert.deepEqual(
    biohazardStage12,
    {
        stage: 'biohazard:12',
        all: ['the varrock guards are out looking for someone carrying'],
        any: [],
        minimum: 12,
    },
    'Biohazard stage 12 is emitted from its exact journal rule needles and proven minimum',
);

const mcannonStage2 = rowsById.get('mcannon')?.journal_stage_keys.find((proof) => proof.stage === 'mcannon:2');
assert.equal(
    mcannonStage2?.minimum,
    2,
    'Dwarf Cannon stage 2 is proven from its switch_int journal page (mcannon_journal.rs2:4,27-35), which gates the guard tower ladder',
);
