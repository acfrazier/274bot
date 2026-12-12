// Crossing dialogues: the loc op handlers that play a dialogue instead of their own work, derived from the
// content scripts by `dialogue-analysis.ts`. A row says when the dialogue plays and lists every answer that lets
// the crossing happen: what the answer shows, the variables it writes, the conditions it passes after the first
// page, and whether the same click crosses or the player must click the loc again. The generator never picks
// between answers; the caller of the navigation chooses (`TravelOptions::crossing_dialogue_prefer`).
// Every accepted dialogue arm becomes a row. A handler the analysis cannot read, or whose accepted path passes a
// condition a row cannot state, is listed in `rejected` with the `file:line` it stopped at.
import fs from 'node:fs';
import path from 'node:path';
import { parseConfigBlocks, parsePack } from './common.ts';
import { analyzeHandler, buildIndex, type Answer, type Arm, type Atom, type ChanceRetry, type Rs2Index, type Step, type Write } from './dialogue-analysis.ts';
import { walkContent } from './gathering-content.ts';

export const CROSSING_DIALOGUES_SCHEMA = 2;

export type CrossingDialogues = { rows: CrossingDialogueRow[]; rejected: { handler: string; at: string; reason: string }[] };
export type CrossingDialogueRow = {
    loc: string;
    loc_id: number;
    op: number;
    /** The handler `if` that plays the dialogue (`file:first-last`). */
    source: string;
    when: WireAtom[];
    unless: WireAtom[][];
    answers: WireAnswer[];
};
export type WireAnswer = {
    steps: WireStep[];
    writes: WireWrite[];
    when: WireAtom[];
    unless: WireAtom[][];
    then: 'crosses' | 'click_again';
    retry?: ChanceRetry;
};
export type WireWrite = { varp: string; value: number | null; source: string };
export type WireAtom =
    | { varp: { name: string; op: string; value: number } }
    | { side: { axis: 'x' | 'z'; op: string } }
    | { npc_near: { npc: string; npc_id: number; radius: number } }
    | { membership: { members: boolean } }
    | { axis_match: { matches: boolean } };
export type WireStep =
    | { page: { speaker: 'npc' | 'player' | 'box'; lines: string[]; source: string } }
    | { choice: { options: string[]; pick: number; source: string } };

function wireAtom(atom: Atom, npcIds: ReadonlyMap<string, number>): WireAtom {
    switch (atom.kind) {
        case 'varp':
            return { varp: { name: atom.name, op: atom.op, value: atom.value } };
        case 'side':
            return { side: { axis: atom.axis, op: atom.op } };
        case 'membership':
            return { membership: { members: atom.members } };
        case 'axis_match':
            return { axis_match: { matches: atom.matches } };
        case 'npc_near': {
            const id = npcIds.get(atom.npc);
            if (id === undefined) throw new Error(`pack/npc.pack has no npc ${atom.npc}`);
            return { npc_near: { npc: atom.npc, npc_id: id, radius: atom.radius } };
        }
        case 'unknown':
            throw new Error(`${atom.source}: unsupported condition ${atom.text}`);
        case 'not':
            throw new Error('a negated condition inside a negated condition cannot be a runtime fact');
    }
}

function wireStep(step: Step): WireStep {
    return step.kind === 'page'
        ? { page: step.page }
        : { choice: { options: step.options, pick: step.pick, source: step.source } };
}

const wireWrite = (write: Write): WireWrite => ({ varp: write.varp, value: write.value, source: write.source });

function wireAnswer(answer: Answer, npcIds: ReadonlyMap<string, number>): WireAnswer {
    return {
        steps: answer.steps.map(wireStep),
        writes: answer.writes.map(wireWrite),
        when: answer.when.map((atom) => wireAtom(atom, npcIds)),
        unless: answer.unless.map((atoms) => atoms.map((atom) => wireAtom(atom, npcIds))),
        then: answer.then,
        ...(answer.retry ? { retry: answer.retry } : {}),
    };
}

function row(loc: string, locId: number, op: number, arm: Arm, npcIds: ReadonlyMap<string, number>): CrossingDialogueRow {
    return {
        loc,
        loc_id: locId,
        op,
        source: arm.arm,
        when: arm.when.map((atom) => wireAtom(atom, npcIds)),
        unless: arm.unless.map((atoms) => atoms.map((atom) => wireAtom(atom, npcIds))),
        answers: arm.answers.map((answer) => wireAnswer(answer, npcIds)),
    };
}

/** Rows for named loc handlers and category handlers that have no named override. */
export function extractCrossingDialogues(content: string, index: Rs2Index = buildIndex(content)): CrossingDialogues {
    const locIds = parsePack(fs.readFileSync(path.join(content, 'pack/loc.pack'), 'utf8'));
    const npcIds = parsePack(fs.readFileSync(path.join(content, 'pack/npc.pack'), 'utf8'));
    const categories = new Map<string, string[]>();
    for (const relative of walkContent(content, 'scripts', ['.loc']).filter((file) => !file.split('/').includes('_test'))) {
        for (const config of parseConfigBlocks(fs.readFileSync(path.join(content, relative), 'utf8'))) {
            const category = config.values.category?.trim();
            if (category) categories.set(category, [...(categories.get(category) ?? []), config.name]);
        }
    }
    const named = new Set(index.blocks.filter((block) => /^oploc[1-5]$/.test(block.kind) && !block.name.startsWith('_'))
        .map((block) => `${block.kind},${block.name}`));
    const rows: CrossingDialogueRow[] = [];
    const rejected: CrossingDialogues['rejected'] = [];
    for (const block of index.blocks) {
        const op = /^oploc([1-5])$/.exec(block.kind)?.[1];
        if (!op) continue;
        const targets = block.name.startsWith('_')
            ? (categories.get(block.name.slice(1)) ?? []).filter((loc) => !named.has(`${block.kind},${loc}`))
            : [block.name];
        if (targets.length === 0) continue;
        try {
            const arms = analyzeHandler(index, block).filter((arm) => arm.answers.length > 0);
            if (arms.length === 0) continue;
            // A handler is a row only whole: one unstatable condition on any accepted path rejects it.
            const made = targets.flatMap((loc) => {
                const locId = locIds.get(loc);
                if (locId === undefined) throw new Error(`${block.span.file}:${block.span.first}: pack/loc.pack has no loc ${loc}`);
                return arms.map((arm) => row(loc, locId, Number(op), arm, npcIds));
            });
            rows.push(...made);
        } catch (error) {
            const message = (error as Error).message;
            const at = /^(\S+:\d+):\s/.exec(message)?.[1] ?? `${block.span.file}:${block.span.first}`;
            rejected.push({ handler: `${block.kind},${block.name}`, at, reason: message.replace(/^\S+:\d+:\s/, '') });
        }
    }
    rows.sort((a, b) => a.loc_id - b.loc_id || a.op - b.op || (a.source < b.source ? -1 : 1));
    return { rows, rejected };
}
