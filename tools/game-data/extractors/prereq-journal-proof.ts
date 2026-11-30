import { stageConditionCases } from './prereq-preservation.ts';
import type { Node } from './gathering-rs2.ts';
import type { RangeWire } from './prereq-steps.ts';

type Domain = RangeWire | readonly RangeWire[] | null;
type PathState = { values: Map<string, string | null>; sinks: string[] };
type JournalTitle = { kind: 'literal'; value: string } | { kind: 'variable'; name: string };
type Operation =
    | { kind: 'declare'; name: string; value: string | null }
    | { kind: 'set'; name: string; value: string }
    | { kind: 'append'; name: string; source: string; suffix: string }
    | { kind: 'journal'; name: string; title: JournalTitle };
type ProgramNode =
    | { kind: 'stmt'; operation: Operation }
    | { kind: 'return' }
    | { kind: 'if'; cond: string; then: ProgramNode[]; els: ProgramNode[] };

function literal(value: string): string | null {
    if (value.includes('\\') || !/^"[^"\\]*"$/.test(value)) return null;
    try {
        const parsed: unknown = JSON.parse(value);
        return typeof parsed === 'string' && !/<[^>]*>/.test(parsed) ? parsed : null;
    } catch {
        return null;
    }
}

function normalizeJournalText(text: string) {
    return text.replace(/@[A-Za-z0-9_]+@/g, '').replace(/\|/g, ' ').replace(/\s+/g, ' ').trim().toLowerCase();
}

function parseStatement(text: string): Operation | null {
    let match = /^def_string\s+(\$[A-Za-z_][A-Za-z0-9_]*)(?:\s*=\s*("(?:[^"\\]|\\.)*"))?$/.exec(text);
    if (match) {
        const value = match[2] === undefined ? '' : literal(match[2]);
        if (match[2] !== undefined && value === null) return null;
        return { kind: 'declare', name: match[1], value };
    }
    match = /^(\$[A-Za-z_][A-Za-z0-9_]*)\s*=\s*("(?:[^"\\]|\\.)*")$/.exec(text);
    if (match) {
        const value = literal(match[2]);
        return value === null ? null : { kind: 'set', name: match[1], value };
    }
    match = /^(\$[A-Za-z_][A-Za-z0-9_]*)\s*=\s*append\((\$[A-Za-z_][A-Za-z0-9_]*),\s*("(?:[^"\\]|\\.)*")\)$/.exec(text);
    if (match) {
        const suffix = literal(match[3]);
        return suffix === null || match[1] !== match[2]
            ? null
            : { kind: 'append', name: match[1], source: match[2], suffix };
    }
    match = /^~quest_journal\(("(?:[^"\\]|\\.)*"),\s*(\$[A-Za-z_][A-Za-z0-9_]*)\)$/.exec(text);
    if (match) {
        const title = literal(match[1]);
        return title === null || title.length === 0
            ? null
            : { kind: 'journal', name: match[2], title: { kind: 'literal', value: title } };
    }
    match = /^~quest_journal\((\$[A-Za-z_][A-Za-z0-9_]*),\s*(\$[A-Za-z_][A-Za-z0-9_]*)\)$/.exec(text);
    if (match) return { kind: 'journal', name: match[2], title: { kind: 'variable', name: match[1] } };
    return null;
}

function validate(nodes: readonly Node[], citedLines: ReadonlySet<number>): { program: ProgramNode[]; conditions: string[] } | null {
    const conditions: string[] = [];
    const visit = (list: readonly Node[]): ProgramNode[] | null => {
        const program: ProgramNode[] = [];
        for (const node of list) {
            if (node.kind === 'while') return null;
            if (node.kind === 'if') {
                if (!citedLines.has(node.line)) return null;
                const then = visit(node.then);
                const els = visit(node.els);
                if (then === null || els === null) return null;
                conditions.push(node.cond);
                program.push({ kind: 'if', cond: node.cond, then, els });
                continue;
            }
            if (!citedLines.has(node.line)) return null;
            if (node.text === 'return') {
                program.push({ kind: 'return' });
                continue;
            }
            const operation = parseStatement(node.text);
            if (operation === null) return null;
            program.push({ kind: 'stmt', operation });
        }
        return program;
    };
    const program = visit(nodes);
    return program === null ? null : { program, conditions };
}

function applyStatement(operation: Operation, state: PathState): boolean {
    if (operation.kind === 'declare') {
        if (state.values.has(operation.name)) return false;
        state.values.set(operation.name, operation.value);
    } else if (operation.kind === 'set') {
        if (!state.values.has(operation.name)) return false;
        state.values.set(operation.name, operation.value);
    } else if (operation.kind === 'append') {
        const current = state.values.get(operation.source);
        if (operation.name !== operation.source || current === null || current === undefined) return false;
        state.values.set(operation.name, current + operation.suffix);
    } else {
        const title = operation.title.kind === 'literal'
            ? operation.title.value
            : state.values.get(operation.title.name);
        const page = state.values.get(operation.name);
        if (title === null || title === undefined || title.length === 0 || page === null || page === undefined) {
            return false;
        }
        state.sinks.push(page);
    }
    return true;
}

type ExecutionResult = 'complete' | 'returned' | 'invalid';

function execute(
    nodes: readonly ProgramNode[],
    state: PathState,
    outcomes: ReadonlyMap<string, boolean>,
): ExecutionResult {
    for (const node of nodes) {
        if (node.kind === 'return') return 'returned';
        if (node.kind === 'stmt') {
            if (!applyStatement(node.operation, state)) return 'invalid';
            continue;
        }
        const outcome = outcomes.get(node.cond);
        if (outcome === undefined) return 'invalid';
        const branch = execute(outcome ? node.then : node.els, state, outcomes);
        if (branch !== 'complete') return branch;
    }
    return 'complete';
}

function isPureSideCondition(condition: string) {
    // obj_gettotal and inv_total(inv, item) read inventory state; every other opaque call stays unsupported.
    return /^~obj_gettotal\(\s*[A-Za-z0-9_]+\s*\)\s*>\s*0$/.test(condition)
        || /^inv_total\(\s*inv\s*,\s*[A-Za-z0-9_]+\s*\)\s*>\s*0$/.test(condition);
}

function journalConditionCases(
    conditions: readonly string[],
    signal: string,
    domain: RangeWire,
    constants: ReadonlyMap<string, number>,
): { values: RangeWire; outcomes: ReadonlyMap<string, boolean> }[] | null {
    const known: string[] = [];
    const sideConditions: string[] = [];
    const signalReference = new RegExp(`%${signal}(?![A-Za-z0-9_])`);
    for (const condition of new Set(conditions)) {
        if (stageConditionCases([condition], signal, domain, constants) !== null) {
            known.push(condition);
        } else if (!signalReference.test(condition) && isPureSideCondition(condition)) {
            sideConditions.push(condition);
        } else {
            return null;
        }
    }
    // Opaque non-varp guards widen each stage case; bound the branch expansion.
    if (sideConditions.length > 8) return null;
    const stages = stageConditionCases(known, signal, domain, constants);
    if (stages === null) return null;
    const outcomesPerStage = 2 ** sideConditions.length;
    const cases: { values: RangeWire; outcomes: ReadonlyMap<string, boolean> }[] = [];
    for (const stage of stages) {
        for (let branch = 0; branch < outcomesPerStage; branch += 1) {
            const outcomes = new Map(stage.outcomes);
            for (let index = 0; index < sideConditions.length; index += 1) {
                outcomes.set(sideConditions[index], (branch & (1 << index)) !== 0);
            }
            cases.push({ values: stage.values, outcomes });
        }
    }
    return cases;
}

/** Prove a conservative range where every matching journal page contains all requested needles. */
export function boundedJournalRange(
    nodes: readonly Node[],
    signal: string,
    constants: ReadonlyMap<string, number>,
    domain: Domain,
    citedLines: ReadonlySet<number>,
    needles: readonly string[],
): RangeWire | null {
    if (domain === null || needles.length === 0 || needles.some((needle) => needle.length === 0)) return null;
    const validated = validate(nodes, citedLines);
    if (validated === null) return null;
    let min = Number.POSITIVE_INFINITY;
    let max = Number.NEGATIVE_INFINITY;
    for (const interval of 'min' in domain ? [domain] : domain) {
        const cases = journalConditionCases(validated.conditions, signal, interval, constants);
        if (cases === null) return null;
        for (const conditionCase of cases) {
            const state: PathState = { values: new Map(), sinks: [] };
            if (
                execute(validated.program, state, conditionCase.outcomes) === 'invalid'
                    || state.sinks.length !== 1
            ) {
                return null;
            }
            const page = normalizeJournalText(state.sinks[0]);
            if (needles.every((needle) => page.includes(needle))) {
                min = Math.min(min, conditionCase.values.min);
                max = Math.max(max, conditionCase.values.max);
            }
        }
    }
    return Number.isFinite(min) ? { min, max } : null;
}
export type JournalStageKeyProof = {
    stage: string;
    all: string[];
    any: string[];
    minimum: number;
};

/** Prove a numeric guide key against the page text selected by its positive rule. */
export function proveJournalStageKey(
    nodes: readonly Node[],
    signal: string,
    constants: ReadonlyMap<string, number>,
    domain: Domain,
    citedLines: ReadonlySet<number>,
    quest: string,
    stage: string,
    all: readonly string[],
    any: readonly string[],
): JournalStageKeyProof | null {
    const match = /^([^:]+):([0-9]+)$/.exec(stage);
    if (match === null || match[1] !== quest) return null;
    const key = Number(match[2]);
    if (!Number.isSafeInteger(key) || all.length === 0 && any.length === 0) return null;

    const positiveAll = all.map(normalizeJournalText);
    const positiveAny = any.map(normalizeJournalText);
    if ([...positiveAll, ...positiveAny].some((needle) => needle.length === 0)) return null;
    const alternatives = positiveAny.length > 0
        ? positiveAny.map((needle) => [...positiveAll, needle])
        : [positiveAll];
    let minimum = Number.POSITIVE_INFINITY;
    for (const needles of alternatives) {
        const range = boundedJournalRange(nodes, signal, constants, domain, citedLines, needles);
        if (range !== null) minimum = Math.min(minimum, range.min);
    }
    if (!Number.isFinite(minimum) || minimum < key) return null;
    return { stage, all: positiveAll, any: positiveAny, minimum };
}
