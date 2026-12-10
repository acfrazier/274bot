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
    // obj_gettotal and inv_total(inv, item) read inventory state, and getbit_range compares bits of another varp
    // (the caller already refused a condition that names the signal itself); every other opaque call stays unsupported.
    return /^~obj_gettotal\(\s*[A-Za-z0-9_]+\s*\)\s*>\s*0$/.test(condition)
        || /^inv_total\(\s*inv\s*,\s*[A-Za-z0-9_]+\s*\)\s*>\s*0$/.test(condition)
        || /^getbit_range\(\s*%[A-Za-z0-9_]+\s*,\s*[0-9]+\s*,\s*[0-9]+\s*\)\s*(?:=|!)\s*[0-9]+$/.test(condition);
}

type BodyLine = { line: number; text: string };
type SwitchFrame = { selector: string; depth: number; cases: number; defaulted: boolean };

/** Brace depth change of one line, outside string literals. */
function braceDelta(text: string) {
    let delta = 0;
    let inString = false;
    for (const ch of text) {
        if (ch === '"') inString = !inString;
        else if (!inString && ch === '{') delta += 1;
        else if (!inString && ch === '}') delta -= 1;
    }
    return delta;
}

/** The if-chain line that replaces one `case` label line, or null for a shape the rewrite does not cover. */
function caseLine(frame: SwitchFrame, labels: string): string | null {
    if (frame.defaulted) return null;
    const close = frame.cases === 0 ? '' : '} else ';
    frame.cases += 1;
    if (labels === 'default') {
        if (frame.cases === 1) return null;
        frame.defaulted = true;
        return `${close}{`;
    }
    const values = labels.split(',').map((label) => label.trim());
    if (values.some((value) => !/^(?:\^[A-Za-z0-9_]+|-?[0-9]+)$/.test(value))) return null;
    return `${close}if (${values.map((value) => `${frame.selector} = ${value}`).join(' | ')}) {`;
}

/**
 * Rewrite every `switch_int(%varp) {` block of a journal body into the equivalent `if`/`else if` chain, line for
 * line, so the prover reads a switch page like an if page: RuneScript runs the first matching `case` and has no
 * fall-through, and a value no case names runs nothing. Only the shape journals use is accepted: the switch opener,
 * each `case <labels> :` and the closing brace stand alone on their lines. Any other shape returns null.
 */
export function switchIntAsIf(body: readonly BodyLine[]): BodyLine[] | null {
    const out: BodyLine[] = [];
    const frames: SwitchFrame[] = [];
    let depth = 0;
    for (const { line, text } of body) {
        const trimmed = text.trim();
        const frame = frames.at(-1);
        const opener = /^switch_int\s*\(\s*(%[A-Za-z0-9_]+)\s*\)\s*\{$/.exec(trimmed);
        const label = /^case\s+([^:]+?)\s*:$/.exec(trimmed);
        if (opener) {
            frames.push({ selector: opener[1], depth, cases: 0, defaulted: false });
            depth += 1;
            out.push({ line, text: '' });
        } else if (frame && depth === frame.depth + 1 && label) {
            const rewritten = caseLine(frame, label[1]);
            if (rewritten === null) return null;
            out.push({ line, text: rewritten });
        } else if (frame && depth === frame.depth + 1 && trimmed === '}') {
            frames.pop();
            depth -= 1;
            out.push({ line, text: frame.cases === 0 ? '' : '}' });
        } else {
            if (/\bswitch_[a-z]+\s*\(|^case\b/.test(trimmed) || (frame && depth === frame.depth + 1 && frame.cases === 0 && trimmed !== '')) {
                return null;
            }
            depth += braceDelta(text);
            if (frame && depth <= frame.depth) return null;
            out.push({ line, text });
        }
    }
    return frames.length === 0 ? out : null;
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
