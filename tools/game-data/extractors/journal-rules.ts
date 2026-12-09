// Derives a quest's journal evidence rows from the journal script itself.
//
// The page script (`[if_button,questlist:<quest>]`) builds one page string per stage. This module runs that
// script for every value the content's writers can produce and records every page it can
// produce. A stage's page is told apart from every other stage's page by one required line (`all`) and the
// lines that only other stages show (`none`): the runtime matches the opened journal against those rules and
// learns the exact stage, also for a stage whose lines later stages restate word for word. A page that no
// line separates from another stage's page gets no rule, so the runtime leaves that stage unknown.
//
// Only a small construct set is run: `def_string`, string literals, `append`, `~quest_journal`, `return`,
// and `if`/`else` on a comparison of the stage varp with a constant or number. A condition that does not
// mention the varp (a skill or inventory query) is run both ways. Anything else is a decode error.
import path from 'node:path';
import fs from 'node:fs';
import { parseRs2Blocks, spanRef, stripComments, walkContent } from './gathering-content.ts';
import { parseBody, type Node } from './gathering-rs2.ts';

export type RangeWire = { min: number; max: number };
export type DerivedJournalRule = { all: string[]; none: string[]; proves: RangeWire; source: string };
export type DerivedJournal = {
    id: string;
    quest: string;
    establishes: { quest: string; signal: string; values: RangeWire };
    after: { proves: RangeWire; after: RangeWire }[];
    reviewed_writes: [];
    rules: DerivedJournalRule[];
    source: string;
};
export type JournalQuestFacts = {
    id: string;
    varp: string;
    complete: number;
    journal_script: string;
};

type Page = { text: string; lines: string[] };
/** The string pieces of each `def_string` variable, in append order. */
type State = { vars: Map<string, string[] | null> };

/** The runtime's page normalisation: colour tags removed, `|` as a space, lowercase. */
export function normalizeJournalText(text: string) {
    return text.replace(/@[A-Za-z0-9_]+@/g, '').replace(/\|/g, ' ').replace(/\s+/g, ' ').trim().toLowerCase();
}

function constants(content: string) {
    const out = new Map<string, number>();
    for (const relative of walkContent(content, 'scripts', ['.constant'])) {
        if (relative.split('/').some((segment) => segment === '_test' || segment === 'debug')) continue;
        for (const raw of fs.readFileSync(path.join(content, relative), 'utf8').split(/\r?\n/)) {
            const match = /^\s*\^([A-Za-z0-9_]+)\s*=\s*(-?\d+)\s*(?:\/\/.*)?$/.exec(raw);
            if (!match) continue;
            const value = Number(match[2]);
            const previous = out.get(match[1]);
            if (previous !== undefined && previous !== value) {
                throw new Error(`journal_rules: conflicting ^${match[1]} constants (${previous}, ${value})`);
            }
            out.set(match[1], value);
        }
    }
    return out;
}

function literal(text: string): string {
    const match = /^"((?:[^"\\]|\\.)*)"$/.exec(text.trim());
    if (!match) throw new Error(`journal_rules: expected a string literal, got ${text}`);
    if (match[1].includes('\\')) throw new Error(`journal_rules: escaped string ${text} is not supported`);
    return match[1];
}

function splitTop(text: string, operator: string) {
    const parts: string[] = [];
    let depth = 0;
    let inString = false;
    let start = 0;
    for (let index = 0; index < text.length; index += 1) {
        const char = text[index];
        if (char === '"') inString = !inString;
        if (inString) continue;
        if (char === '(') depth += 1;
        else if (char === ')') depth -= 1;
        else if (char === operator && depth === 0) {
            parts.push(text.slice(start, index));
            start = index + 1;
        }
    }
    parts.push(text.slice(start));
    return parts.map((part) => part.trim());
}

type Compare = (stage: number) => boolean | null;

/** `null`: the condition does not mention the stage varp (run both ways). */
function stageCondition(cond: string, varp: string, consts: ReadonlyMap<string, number>): Compare | null {
    const atoms = splitTop(cond, '&');
    const tests: Compare[] = [];
    let mentions = false;
    for (const atom of atoms) {
        const mentioned = atom.includes(`%${varp}`);
        if (!mentioned) continue;
        mentions = true;
        const match = /^%([A-Za-z0-9_]+)\s*(<=|>=|!=|=|<|>)\s*(?:\^([A-Za-z0-9_]+)|(-?\d+))$/.exec(atom);
        if (!match || match[1] !== varp) throw new Error(`journal_rules: unsupported stage condition ${cond}`);
        const value = match[3] === undefined ? Number(match[4]) : consts.get(match[3]);
        if (value === undefined) throw new Error(`journal_rules: unknown constant in ${cond}`);
        const op = match[2];
        tests.push((stage) =>
            op === '=' ? stage === value
                : op === '!=' ? stage !== value
                    : op === '<' ? stage < value
                        : op === '>' ? stage > value
                            : op === '<=' ? stage <= value
                                : stage >= value);
    }
    if (!mentions) {
        if (atoms.some((atom) => atom.includes('|'))) throw new Error(`journal_rules: unsupported condition ${cond}`);
        return null;
    }
    if (atoms.some((atom) => !atom.includes(`%${varp}`))) {
        // A conjunction of a stage test and an unrelated query: both outcomes of the query stay possible,
        // so the page set is the union over the stage test alone.
        return (stage) => tests.every((test) => test(stage)) ? null : false;
    }
    return (stage) => tests.every((test) => test(stage));
}

function clone(state: State): State {
    return { vars: new Map([...state.vars].map(([name, value]) => [name, value === null ? null : [...value]])) };
}

/** Every page the nodes can produce for `stage`; a returned state ends its path. */
const MAX_LIVE_STATES = 4096;

function run(
    nodes: readonly Node[],
    states: State[],
    stage: number,
    varp: string,
    consts: ReadonlyMap<string, number>,
    pages: Page[],
): State[] {
    if (states.length > MAX_LIVE_STATES) {
        throw new Error('journal_rules: branch count exceeds analysis limit');
    }
    let live = states;
    for (const node of nodes) {
        if (live.length === 0) return live;
        if (node.kind === 'while') throw new Error(`journal_rules: loops are not supported (line ${node.line})`);
        if (node.kind === 'if') {
            const test = stageCondition(node.cond, varp, consts);
            const next: State[] = [];
            const taken = test?.(stage) ?? null;
            if (taken !== null) {
                next.push(...run(taken ? node.then : node.els, live, stage, varp, consts, pages));
            } else {
                next.push(...run(node.then, live.map(clone), stage, varp, consts, pages));
                next.push(...run(node.els, live.map(clone), stage, varp, consts, pages));
            }
            if (next.length > MAX_LIVE_STATES) {
                throw new Error('journal_rules: branch count exceeds analysis limit');
            }
            live = next;
            continue;
        }
        const text = node.text;
        let match = /^def_string\s+(\$[A-Za-z0-9_]+)(?:\s*=\s*(.+))?$/.exec(text);
        if (match) {
            const value = match[2] === undefined ? null : literal(match[2]);
            for (const state of live) state.vars.set(match[1], value === null ? [] : [value]);
            continue;
        }
        match = /^(\$[A-Za-z0-9_]+)\s*=\s*append\(\s*(\$[A-Za-z0-9_]+)\s*,\s*(".*")\s*\)$/.exec(text);
        if (match && match[1] === match[2]) {
            const suffix = literal(match[3]);
            for (const state of live) {
                const current = state.vars.get(match[1]);
                if (current === undefined || current === null) {
                    throw new Error(`journal_rules: ${match[1]} used before def_string (line ${node.line})`);
                }
                current.push(suffix);
            }
            continue;
        }
        match = /^(\$[A-Za-z0-9_]+)\s*=\s*(".*")$/.exec(text);
        if (match) {
            const value = literal(match[2]);
            for (const state of live) {
                if (!state.vars.has(match[1])) throw new Error(`journal_rules: ${match[1]} used before def_string (line ${node.line})`);
                state.vars.set(match[1], [value]);
            }
            continue;
        }
        match = /^~quest_journal\(\s*".*"\s*,\s*(\$[A-Za-z0-9_]+)\s*\)$/.exec(text);
        if (match) {
            for (const state of live) {
                const value = state.vars.get(match[1]);
                if (value === undefined || value === null || value.length === 0) {
                    throw new Error(`journal_rules: empty journal page (line ${node.line})`);
                }
                pages.push({ text: value.join(''), lines: [...value] });
            }
            continue;
        }
        if (/^return\s*;?$/.test(text)) return [];
        throw new Error(`journal_rules: unsupported statement ${text} (line ${node.line})`);
    }
    return live;
}



/** Pages the journal script can show when the stage varp holds `stage`. */
export function pagesForStage(
    nodes: readonly Node[],
    stage: number,
    varp: string,
    consts: ReadonlyMap<string, number>,
): Page[] {
    const pages: Page[] = [];
    run(nodes, [{ vars: new Map() }], stage, varp, consts, pages);
    if (pages.length === 0) throw new Error(`journal_rules: stage ${stage} shows no journal page`);
    return pages;
}

/** Enumerate the complete writer domain under a bounded analysis budget; never assume unnamed values absent. */
function stageValues(domain: readonly RangeWire[] | null): number[] {
    if (domain === null || domain.length === 0) throw new Error('journal_rules: unknown writer domain');
    const values = new Set<number>();
    for (const { min, max } of domain) {
        if (!Number.isSafeInteger(min) || !Number.isSafeInteger(max) || min > max) {
            throw new Error('journal_rules: invalid writer domain');
        }
        if (max - min >= 4096) throw new Error('journal_rules: writer domain exceeds analysis limit');
        for (let value = min; value <= max; value += 1) {
            values.add(value);
            if (values.size > 4096) throw new Error('journal_rules: writer domain exceeds analysis limit');
        }
    }
    return [...values].sort((a, b) => a - b);
}

/** The distinct normalised lines of one page. */
function pageLines(page: Page) {
    const whole = normalizeJournalText(page.text);
    const lines = page.lines.map(normalizeJournalText).filter((line) => line.length > 0 && whole.includes(line));
    return { whole, lines: [...new Set(lines)] };
}

type PageFacts = { stage: number; whole: string; lines: string[] };

/** The runtime match: every `all` line present, no `none` line present. */
export function matches(rule: DerivedJournalRule, page: string) {
    return rule.all.every((line) => page.includes(line)) && rule.none.every((line) => !page.includes(line));
}

/**
 * One rule for one page `variant` of `stage`: its `all` line and its `none` lines are chosen so that no page
 * of another stage satisfies the rule. Returns null when another stage's page cannot be told apart.
 */
function ruleFor(stage: number, variant: PageFacts, pages: readonly PageFacts[]): Omit<DerivedJournalRule, 'source'> | null {
    const rivals = pages.filter((other) => other.stage !== stage);
    // The required line that leaves the fewest rivals.
    let best: string | null = null;
    let bestLeft = Number.POSITIVE_INFINITY;
    for (const line of variant.lines) {
        const left = rivals.filter((rival) => rival.whole.includes(line)).length;
        if (left < bestLeft) {
            best = line;
            bestLeft = left;
        }
    }
    if (best === null) return null;
    const required = best;
    let remaining = rivals.filter((rival) => rival.whole.includes(required));
    const none: string[] = [];
    while (remaining.length > 0) {
        // A line some rival shows and this variant never does, covering the most rivals.
        const candidates = new Map<string, number>();
        for (const rival of remaining) {
            for (const line of rival.lines) {
                if (!variant.whole.includes(line)) candidates.set(line, (candidates.get(line) ?? 0) + 1);
            }
        }
        let pick: string | null = null;
        let covers = 0;
        for (const [line, count] of candidates) {
            if (count > covers) {
                pick = line;
                covers = count;
            }
        }
        if (pick === null) return null;
        const excluded = pick;
        none.push(excluded);
        remaining = remaining.filter((rival) => !rival.whole.includes(excluded));
    }
    return { all: [required], none, proves: { min: stage, max: stage } };
}

/**
 * Derive the journal row of a quest: one exact rule per stage page variant, so a read proves the exact stage.
 * A stage whose page cannot be told apart from another stage's page gets no rule, and the runtime leaves it
 * unknown. Every value in the content writer domain participates, including values the journal never names.
 */
export function deriveJournalRows(
    content: string,
    quest: JournalQuestFacts,
    writtenValues: readonly RangeWire[] | null,
    afterWindow?: (proves: RangeWire) => RangeWire,
): DerivedJournal[] {
    const consts = constants(content);
    const file = path.join(content, quest.journal_script);
    const blocks = parseRs2Blocks(quest.journal_script, stripComments(fs.readFileSync(file, 'utf8')))
        .filter((block) => block.kind === 'if_button' && block.name === `questlist:${quest.id}`);
    if (blocks.length !== 1) throw new Error(`journal_rules: ${quest.id} has ${blocks.length} journal pages`);
    const source = spanRef(blocks[0].span);
    const nodes = parseBody(blocks[0].body);
    const stages = stageValues(writtenValues);
    const pages: PageFacts[] = stages.flatMap((stage) =>
        pagesForStage(nodes, stage, quest.varp, consts).map((page) => ({ stage, ...pageLines(page) })));

    const rules: DerivedJournalRule[] = [];
    for (const variant of pages) {
        const rule = ruleFor(variant.stage, variant, pages);
        if (rule !== null && !rules.some((known) =>
            JSON.stringify({ ...known, source: undefined }) === JSON.stringify(rule))) {
            rules.push({ ...rule, source });
        }
    }
    const usable = stages.filter((stage) => pages.filter((page) => page.stage === stage)
        .every((page) => rules.some((rule) => rule.proves.min === stage && matches(rule, page.whole))));
    if (usable.length === 0) return [];
    const top = stages[stages.length - 1];
    const after = usable.map((stage) => {
        const proves = { min: stage, max: stage };
        return { proves, after: afterWindow ? afterWindow(proves) : { min: stage, max: top } };
    });
    return [{
        id: `${quest.id}:journal`,
        quest: quest.id,
        establishes: { quest: quest.id, signal: quest.varp, values: { min: stages[0], max: top } },
        after,
        reviewed_writes: [],
        rules: rules.filter((rule) => usable.includes(rule.proves.min)),
        source,
    }];
}
