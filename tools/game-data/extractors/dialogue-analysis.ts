// Dialogue analysis of RuneScript handlers: runs a handler (and the labels it jumps to) symbolically and reports
// every dialogue it can play, the condition it plays under, the choices it offers, the variables it writes, and
// whether the handler's own work (the crossing: it moves the player) happens in the same click or in the next.
//
// What is interpreted: `if`/`else` on a conjunction of `%varp <cmp> <int>`, `coord{x,z}(coord) <cmp>
// coord{x,z}(loc_coord)`, membership, `check_axis(coord, loc_coord, loc_angle)` and
// `npc_find(coord, <npc>, <radius>, 0) = true`; `switch_*` on a choice or a known integer; `@label` jumps;
// `return`; `%varp = <int>`; `def_int`/`$x =` of integers and choices; and the page and choice procs the content
// itself defines (a proc that opens a chat interface, found by reading the procs).
// Every other statement is an opaque effect. An opaque effect that changes what a later condition reads (the
// npcs around the player, the player's position, a variable a called proc writes) is tracked, and a condition
// read after it is not the click's first state: that path is an error with `file:line`, not a guess. A construct
// the analysis cannot follow on a path that plays a dialogue is an error with `file:line`; on a path without
// dialogue it is skipped.
//
// A move command in a called proc is a proof of the crossing only when every way through that proc reaches it. A
// move behind a condition or an early return of the proc is not interpreted: the handler is an error with the
// `file:line` of that guard. A variable a statement the analysis does not interpret may have written loses its
// earlier known value until an interpreted write sets it again.
import fs from 'node:fs';
import path from 'node:path';
import { parseRs2Blocks, stripComments, walkContent, type Rs2Block } from './gathering-content.ts';
import { parseTree, splitTop, type Tree } from './rs2-tree.ts';

export type Cmp = '=' | '!=' | '<' | '>' | '<=' | '>=';
export type Atom =
    | { kind: 'varp'; name: string; op: Cmp; value: number }
    | { kind: 'side'; axis: 'x' | 'z'; op: Cmp }
    | { kind: 'npc_near'; npc: string; radius: number }
    | { kind: 'membership'; members: boolean }
    | { kind: 'axis_match'; matches: boolean }
    | { kind: 'not'; all: Atom[] }
    | { kind: 'unknown'; text: string; source: string };
export type Page = { speaker: 'npc' | 'player' | 'box'; lines: string[]; source: string };
export type Step =
    | { kind: 'page'; page: Page }
    | { kind: 'choice'; options: string[]; pick: number; value: number; source: string };
export type Write = { varp: string; value: number | null; source: string };
export type ChanceRetry = { failure_messages: string[]; failure_damage: number; source: string };
export type Poison = { source: string; reason: string };

/** One way a handler can run, from its first statement to its end. */
export type Path = {
    /** Every condition the path passed, in order, as facts about the state at the start of the click. */
    requires: Atom[];
    steps: Step[];
    writes: Write[];
    /**
     * `requires` and the span of the handler's own `if` that holds the path at its first dialogue page (empty when
     * the handler plays the dialogue unconditionally); `null` when the path shows no dialogue.
     */
    first: { requires: Atom[]; arm: string } | null;
    /**
     * The path runs a move command (directly or in a called proc) after its last dialogue step: the handler's own
     * crossing work. A move between pages is part of the dialogue's story, not the crossing.
     */
    moves: boolean;
    /** What opaque statements of the path may have changed: `npc`, `pos` or `varp:<name>`, with `file:line`. */
    changed: Map<string, string>;
    /**
     * Variables an opaque statement may have written after the path's last interpreted write of them (the
     * `file:line` of that statement). A known value of such a variable is stale until an interpreted write sets it.
     */
    overwritten: Map<string, string>;
    /**
     * The path, after its last dialogue step, calls a proc that reaches a move command only on some ways through
     * it. That is no proof of a crossing: `file:line` of the guarding condition and why.
     */
    guarded: Poison | null;
    poison: Poison | null;
};

type DialogueProc =
    | { kind: 'page'; textArg: number; speaker: Page['speaker'] }
    | { kind: 'choice'; options: number }
    | { kind: 'other' };

export type Rs2Index = {
    blocks: Rs2Block[];
    byName: Map<string, Rs2Block[]>;
    consts: Map<string, number>;
    dialogue: Map<string, DialogueProc>;
    reach?: Map<string, Reach>;
    moves?: Map<string, Move>;
};

const here = (block: Rs2Block, line: number) => `${block.span.file}:${line}`;
const tag = (kind: string, name: string) => `${kind},${name}`;

function constants(content: string, files: readonly string[]) {
    const out = new Map<string, number>();
    for (const relative of files) {
        for (const raw of fs.readFileSync(path.join(content, relative), 'utf8').split(/\r?\n/)) {
            const match = /^\s*\^([A-Za-z0-9_]+)\s*=\s*(-?\d+)\s*(?:\/\/.*)?$/.exec(raw);
            if (!match) continue;
            const value = Number(match[2]);
            const previous = out.get(match[1]);
            if (previous !== undefined && previous !== value) {
                throw new Error(`${relative}: ^${match[1]} is defined twice (${previous}, ${value})`);
            }
            out.set(match[1], value);
        }
    }
    return out;
}

/** Read every script below `scripts/` (outside `_test` folders) once. */
export function buildIndex(content: string): Rs2Index {
    const keep = (relative: string) => !relative.split('/').includes('_test');
    const constFiles = walkContent(content, 'scripts', ['.constant']).filter(keep);
    const blocks: Rs2Block[] = [];
    for (const relative of walkContent(content, 'scripts', ['.rs2']).filter(keep)) {
        blocks.push(...parseRs2Blocks(relative, stripComments(fs.readFileSync(path.join(content, relative), 'utf8'))));
    }
    const byName = new Map<string, Rs2Block[]>();
    for (const block of blocks) {
        const key = tag(block.kind, block.name);
        byName.set(key, [...(byName.get(key) ?? []), block]);
    }
    const index: Rs2Index = { blocks, byName, consts: constants(content, constFiles), dialogue: new Map() };
    index.dialogue = dialogueProcs(index);
    return index;
}

const bodyText = (block: Rs2Block) => block.body.map((line) => line.text).join('\n');
const calls = (block: Rs2Block) => [...bodyText(block).matchAll(/~(\.?[A-Za-z0-9_]+)\s*\(/g)].map((match) => match[1]);

/** The procs that show a dialogue page or a choice, read from their own bodies. */
function dialogueProcs(index: Rs2Index): Map<string, DialogueProc> {
    const procs = new Map(index.blocks.filter((block) => block.kind === 'proc').map((block) => [block.name, block]));
    const memo = new Map<string, boolean>();
    const reaches = (name: string, needle: string, trail: string[] = []): boolean => {
        const block = procs.get(name);
        if (!block || trail.includes(name)) return false;
        if (bodyText(block).includes(needle)) return true;
        return calls(block).some((callee) => reaches(callee, needle, [...trail, name]));
    };
    const out = new Map<string, DialogueProc>();
    for (const [name, block] of procs) {
        if (!memo.has(name)) memo.set(name, reaches(name, 'if_openchat('));
        if (!memo.get(name)) continue;
        const signature = /^\(([^)]*)\)\s*(?:\(([^)]*)\))?/.exec(block.params);
        const params = (signature?.[1] ?? '').split(',').map((part) => part.trim()).filter(Boolean)
            .map((part) => /^(\w+)\s+\$(\w+)$/.exec(part)).map((match) => ({ type: match?.[1], name: match?.[2] }));
        const returns = (signature?.[2] ?? '').trim();
        const pairs = params.every((param, at) => param.type === (at % 2 === 0 ? 'string' : 'int') || at === params.length - 1);
        if (returns === 'int' && params.length >= 4 && pairs && params[0].name?.startsWith('string')) {
            out.set(name, { kind: 'choice', options: Math.floor(params.length / 2) });
            continue;
        }
        const textArg = params.findIndex((param) => param.type === 'string' && param.name === 'string');
        if (returns === '' && textArg >= 0) {
            const speaker = reaches(name, 'if_setnpchead(') ? 'npc' : reaches(name, 'if_setplayerhead(') ? 'player' : 'box';
            out.set(name, { kind: 'page', textArg, speaker });
        } else {
            out.set(name, { kind: 'other' });
        }
    }
    return out;
}

// ---- conditions ---------------------------------------------------------------------------------------------

const COMPARE = /^(<=|>=|!=|!|=|<|>)$/;
const norm = (op: string): Cmp => (op === '!' ? '!=' : (op as Cmp));
const holds = (left: number, op: Cmp, right: number) =>
    op === '=' ? left === right : op === '!=' ? left !== right : op === '<' ? left < right
        : op === '>' ? left > right : op === '<=' ? left <= right : left >= right;
const flip: Record<Cmp, Cmp> = { '=': '!=', '!=': '=', '<': '>=', '>=': '<', '>': '<=', '<=': '>' };

function intValue(text: string, consts: ReadonlyMap<string, number>, vars?: ReadonlyMap<string, Value>): number | undefined {
    const t = text.trim();
    if (/^-?\d+$/.test(t)) return Number(t);
    if (t.startsWith('^')) return consts.get(t.slice(1));
    const bound = t.startsWith('$') ? vars?.get(t) : undefined;
    return typeof bound === 'number' ? bound : undefined;
}

/** A string literal, or a variable bound to one. */
function stringValue(text: string, vars?: ReadonlyMap<string, Value>): string | null {
    const t = text.trim();
    const match = /^"([^"\\]*)"$/.exec(t);
    if (match) return match[1];
    const bound = t.startsWith('$') ? vars?.get(t) : undefined;
    return typeof bound === 'string' ? bound : null;
}

function parseAtom(text: string, index: Rs2Index, source: string): Atom {
    let t = text.trim();
    while (t.startsWith('(') && t.endsWith(')') && balanced(t.slice(1, -1))) t = t.slice(1, -1).trim();
    let match = /^%([A-Za-z0-9_]+)\s*(<=|>=|!=|!|=|<|>)\s*(.+)$/.exec(t);
    if (match) {
        const value = intValue(match[3], index.consts);
        if (value !== undefined) return { kind: 'varp', name: match[1], op: norm(match[2]), value };
    }
    match = /^coord([xz])\(coord\)\s*(<=|>=|!=|!|=|<|>)\s*coord([xz])\(loc_coord\)$/.exec(t);
    if (match && match[1] === match[3]) return { kind: 'side', axis: match[1] as 'x' | 'z', op: norm(match[2]) };
    match = /^npc_find\(\s*coord\s*,\s*([A-Za-z0-9_]+)\s*,\s*(\d+)\s*,\s*0\s*\)\s*=\s*true$/.exec(t);
    if (match) return { kind: 'npc_near', npc: match[1], radius: Number(match[2]) };
    match = /^(map_members|~check_axis\(\s*coord\s*,\s*loc_coord\s*,\s*loc_angle\s*\))\s*(=|!=|!)\s*(.+)$/.exec(t);
    if (match) {
        const value = match[3] === 'true' ? 1 : match[3] === 'false' ? 0 : intValue(match[3], index.consts);
        if (value === 0 || value === 1) {
            const expected = (value === 1) === (norm(match[2]) === '=');
            return match[1] === 'map_members'
                ? { kind: 'membership', members: expected }
                : { kind: 'axis_match', matches: expected };
        }
    }
    return { kind: 'unknown', text: t, source };
}

function balanced(text: string) {
    let depth = 0;
    for (const char of text) {
        if (char === '(') depth += 1;
        else if (char === ')') depth -= 1;
        if (depth < 0) return false;
    }
    return depth === 0;
}

function conjunction(cond: string, index: Rs2Index, source: string): Atom[] {
    if (splitTop(cond, '|').length > 1) return [{ kind: 'unknown', text: cond, source }];
    return splitTop(cond, '&').map((atom) => parseAtom(atom, index, source));
}

/** False when the variable conditions contradict each other (a branch that can never run). */
function satisfiable(atoms: readonly Atom[]): boolean {
    const bounds = new Map<string, { lo: number; hi: number; not: Set<number> }>();
    for (const atom of atoms) {
        if (atom.kind !== 'varp') continue;
        const bound = bounds.get(atom.name) ?? { lo: Number.NEGATIVE_INFINITY, hi: Number.POSITIVE_INFINITY, not: new Set<number>() };
        bounds.set(atom.name, bound);
        if (atom.op === '=') {
            bound.lo = Math.max(bound.lo, atom.value);
            bound.hi = Math.min(bound.hi, atom.value);
        } else if (atom.op === '!=') bound.not.add(atom.value);
        else if (atom.op === '<') bound.hi = Math.min(bound.hi, atom.value - 1);
        else if (atom.op === '<=') bound.hi = Math.min(bound.hi, atom.value);
        else if (atom.op === '>') bound.lo = Math.max(bound.lo, atom.value + 1);
        else bound.lo = Math.max(bound.lo, atom.value);
    }
    return [...bounds.values()].every((bound) => bound.lo <= bound.hi && !(bound.lo === bound.hi && bound.not.has(bound.lo)));
}

function negate(atoms: Atom[]): Atom {
    if (atoms.length === 1) {
        const [atom] = atoms;
        if (atom.kind === 'varp' || atom.kind === 'side') return { ...atom, op: flip[atom.op] };
        if (atom.kind === 'not' && atom.all.length === 1) return atom.all[0];
    }
    return { kind: 'not', all: atoms };
}

/** The integer conditions `$var <cmp> <int>` joined by `&`/`|`, when every operand is known. */
function evalConcrete(cond: string, index: Rs2Index, vars: ReadonlyMap<string, Value>): boolean | null {
    const any = splitTop(cond, '|').map((alternative) => splitTop(alternative, '&').map((atom) => {
        const match = /^(\$[A-Za-z0-9_]+)\s*(<=|>=|!=|!|=|<|>)\s*(.+)$/.exec(atom.trim());
        if (!match) return null;
        const left = vars.get(match[1]);
        const right = intValue(match[3], index.consts, vars);
        return left === undefined || right === undefined ? null : holds(left, norm(match[2]), right);
    }));
    if (any.some((all) => all.some((value) => value === null))) return null;
    return any.some((all) => all.every(Boolean));
}

// ---- symbolic run -------------------------------------------------------------------------------------------

type Value = number | string;
type State = Path & {
    vars: Map<string, Value>;
    arms: { block: Rs2Block; line: number; end: number }[];
};
type Context = { index: Rs2Index; handler: Rs2Block; finished: State[]; trail: string[] };

const MAX_STATES = 256;
const MAX_JUMP_DEPTH = 8;

const clone = (state: State): State => ({
    ...state,
    requires: [...state.requires],
    steps: [...state.steps],
    writes: [...state.writes],
    changed: new Map(state.changed),
    overwritten: new Map(state.overwritten),
    vars: new Map(state.vars),
    arms: [...state.arms],
});

// ---- effects of opaque statements ---------------------------------------------------------------------------

// The engine commands that change what a condition reads (engine/src/engine/script/handlers/NpcOps.ts and
// PlayerOps.ts): the npcs around the player, and the player's own position. `MOVES` also move the player
// across a crossing.
const NPC_CHANGES = /\bnpc_(?:add|del|changetype|changetype_keepall|tele|walk|walktrigger|setmode)\s*\(/;
const MOVES = /\bp_(?:teleport|telejump|walk|exactmove)\s*\(/;

/** What a piece of script may change (`npc`, `pos`, `varp:<name>`) and whether it contains a move command. */
type Reach = { changes: Set<string>; moves: boolean };

/** Variables the text assigns (`%name = ...` as a statement, as opposed to a comparison). */
function varpWrites(text: string): string[] {
    const out: string[] = [];
    for (const match of text.matchAll(/(^|[^A-Za-z0-9_$%^])%([A-Za-z_][A-Za-z0-9_]*)\s*=(?!=)/g)) {
        const before = text.slice(0, match.index + match[1].length).trimEnd();
        if (before === '' || /[{;)]$/.test(before) || /\belse$/.test(before)) out.push(match[2]);
    }
    return out;
}

// A proc call is `~name(args)` or a bare `~name`.
const calledProcs = (text: string) => [...text.matchAll(/~(\.?[A-Za-z0-9_]+)/g)].map((match) => match[1]);
const jumpedLabels = (text: string) =>
    [...text.matchAll(/(?:^|[;{})]|\belse)\s*@([A-Za-z_][A-Za-z0-9_]*)\s*(?:\(|;|$)/gm)].map((match) => match[1]);

function scan(text: string, into: Reach) {
    if (NPC_CHANGES.test(text)) into.changes.add('npc');
    if (MOVES.test(text)) {
        into.changes.add('pos');
        into.moves = true;
    }
    for (const name of varpWrites(text)) into.changes.add(`varp:${name}`);
}

/** Everything the proc `name` and the procs and labels it reaches may change (memoised per index). */
function procReach(index: Rs2Index, name: string): Reach {
    const memo = (index.reach ??= new Map());
    let found = memo.get(name);
    if (found) return found;
    const result: Reach = { changes: new Set(), moves: false };
    const seen = new Set<Rs2Block>();
    const visit = (kind: string, target: string) => {
        for (const block of index.byName.get(tag(kind, target)) ?? []) {
            if (seen.has(block)) continue;
            seen.add(block);
            const text = bodyText(block);
            scan(text, result);
            for (const callee of calledProcs(text)) visit('proc', callee);
            for (const label of jumpedLabels(text)) visit('label', label);
        }
    };
    visit('proc', name);
    found = result;
    memo.set(name, found);
    return found;
}

function textReach(index: Rs2Index, text: string): Reach {
    const result: Reach = { changes: new Set(), moves: false };
    scan(text, result);
    for (const callee of calledProcs(text)) {
        const inner = procReach(index, callee);
        inner.changes.forEach((key) => result.changes.add(key));
        result.moves ||= inner.moves;
    }
    return result;
}

// ---- moves inside called procs ------------------------------------------------------------------------------

/**
 * Whether a piece of script moves the player on every way through it. A called proc is read with the values its
 * caller passes (integers, and coordinates as offsets from the player's or the loc's position): a condition those
 * values decide is followed, and the way it does not take is not a way through the proc. Any other condition or
 * early return is not interpreted. A move that only some ways through the proc reach is `guarded`: it proves
 * nothing, and the guarding condition is named.
 */
type Move = { kind: 'none' } | { kind: 'always' } | { kind: 'guarded'; source: string; reason: string };
const NO_MOVE: Move = { kind: 'none' };
const ALWAYS_MOVE: Move = { kind: 'always' };
const MAX_CALL_DEPTH = 8;

// What a called proc's variables hold: an integer that is linear in coordinate components (`x:coord` is the
// player's x at the call), or a coordinate as an offset from a base coordinate (`coord` or `loc_coord`).
type Lin = { c: number; t: Record<string, number> };
type Crd = { base: string; dx: number; dy: number; dz: number };
type Val = Lin | Crd;
type Env = Map<string, Val>;

const isCrd = (value: Val | undefined): value is Crd => !!value && 'base' in value;
const isKnown = (value: Val | undefined): value is Lin => !!value && !isCrd(value) && Object.keys(value.t).length === 0;
const constant = (c: number): Lin => ({ c, t: {} });

function combine(left: Lin, right: Lin, sign: 1 | -1): Lin {
    const t = { ...left.t };
    for (const [key, value] of Object.entries(right.t)) {
        const next = (t[key] ?? 0) + sign * value;
        if (next === 0) delete t[key];
        else t[key] = next;
    }
    return { c: left.c + sign * right.c, t };
}

/** The text of the first top-level comparison operator, as `[left, operator, right]`. */
function splitCompare(text: string): [string, string, string] | null {
    let depth = 0;
    let quoted = false;
    for (let at = 0; at < text.length; at += 1) {
        const ch = text[at];
        if (ch === '"') quoted = !quoted;
        if (quoted) continue;
        if (ch === '(') depth += 1;
        else if (ch === ')') depth -= 1;
        else if (depth === 0 && /[<>=!]/.test(ch)) {
            const op = /^(<=|>=|!=|<|>|=|!)/.exec(text.slice(at))![1];
            return [text.slice(0, at).trim(), op, text.slice(at + op.length).trim()];
        }
    }
    return null;
}

/** `calc(...)`: `+ - * /` and parentheses over known operands; a product or quotient needs known operands. */
function evalArithmetic(text: string, env: Env, consts: ReadonlyMap<string, number>): Lin | undefined {
    let at = 0;
    const skip = () => {
        while (text[at] === ' ' || text[at] === '\t' || text[at] === '\n') at += 1;
    };
    const operand = (): Lin | undefined => {
        skip();
        if (text[at] === '-') {
            at += 1;
            const inner = operand();
            return inner && combine(constant(0), inner, -1);
        }
        if (text[at] === '(') {
            at += 1;
            const inner = sum();
            skip();
            if (text[at] !== ')') return undefined;
            at += 1;
            return inner;
        }
        const start = at;
        while (at < text.length && /[A-Za-z0-9_$^.]/.test(text[at])) at += 1;
        if (text[at] === '(') {
            let depth = 0;
            for (; at < text.length; at += 1) {
                if (text[at] === '(') depth += 1;
                else if (text[at] === ')') {
                    depth -= 1;
                    if (depth === 0) {
                        at += 1;
                        break;
                    }
                }
            }
        }
        const value = evalValue(text.slice(start, at), env, consts);
        return value && !isCrd(value) ? value : undefined;
    };
    const product = (): Lin | undefined => {
        let value = operand();
        for (skip(); value && (text[at] === '*' || text[at] === '/'); skip()) {
            const op = text[at];
            at += 1;
            const next = operand();
            if (!next) return undefined;
            if (op === '*') {
                const scale = (by: Lin, other: Lin): Lin => ({ c: by.c * other.c, t: Object.fromEntries(Object.entries(other.t).map(([key, n]) => [key, n * by.c])) });
                if (isKnown(value)) value = scale(value, next);
                else if (isKnown(next)) value = scale(next, value);
                else return undefined;
            } else {
                if (!isKnown(value) || !isKnown(next) || next.c === 0) return undefined;
                value = constant(Math.trunc(value.c / next.c));
            }
        }
        return value;
    };
    const sum = (): Lin | undefined => {
        let value = product();
        for (skip(); value && (text[at] === '+' || text[at] === '-'); skip()) {
            const sign = text[at] === '+' ? 1 : -1;
            at += 1;
            const next = product();
            if (!next) return undefined;
            value = combine(value, next, sign);
        }
        return value;
    };
    const result = sum();
    skip();
    return at === text.length ? result : undefined;
}

/** One expression of a called proc: a known integer, a coordinate offset, or `undefined` when it is neither. */
function evalValue(text: string, env: Env, consts: ReadonlyMap<string, number>): Val | undefined {
    const t = text.trim();
    if (/^-?\d+$/.test(t)) return constant(Number(t));
    if (t === 'true' || t === 'false') return constant(t === 'true' ? 1 : 0);
    if (t.startsWith('^')) {
        const value = consts.get(t.slice(1));
        return value === undefined ? undefined : constant(value);
    }
    if (t.startsWith('$')) return env.get(t);
    if (t === 'coord' || t === 'loc_coord') return { base: t, dx: 0, dy: 0, dz: 0 };
    let match = /^calc\((.*)\)$/s.exec(t);
    if (match && balanced(match[1])) return evalArithmetic(match[1], env, consts);
    match = /^movecoord\((.*)\)$/s.exec(t);
    if (match && balanced(match[1])) {
        const args = splitArgs(match[1]);
        if (args.length !== 4) return undefined;
        const base = evalValue(args[0], env, consts);
        const [dx, dy, dz] = args.slice(1).map((arg) => evalValue(arg, env, consts));
        if (!isCrd(base) || !isKnown(dx) || !isKnown(dy) || !isKnown(dz)) return undefined;
        return { base: base.base, dx: base.dx + dx.c, dy: base.dy + dy.c, dz: base.dz + dz.c };
    }
    match = /^coord([xyz])\((.*)\)$/s.exec(t);
    if (match && balanced(match[2])) {
        const base = evalValue(match[2], env, consts);
        if (!isCrd(base)) return undefined;
        const offset = match[1] === 'x' ? base.dx : match[1] === 'y' ? base.dy : base.dz;
        return { c: offset, t: { [`${match[1]}:${base.base}`]: 1 } };
    }
    return undefined;
}

/** A condition of a called proc under what its variables hold: `null` when they do not decide it. */
function evalGuard(text: string, env: Env, consts: ReadonlyMap<string, number>): boolean | null {
    let t = text.trim();
    while (t.startsWith('(') && t.endsWith(')') && balanced(t.slice(1, -1))) t = t.slice(1, -1).trim();
    const any = splitTop(t, '|');
    if (any.length > 1) {
        const values = any.map((part) => evalGuard(part, env, consts));
        return values.includes(true) ? true : values.includes(null) ? null : false;
    }
    const all = splitTop(t, '&');
    if (all.length > 1) {
        const values = all.map((part) => evalGuard(part, env, consts));
        return values.includes(false) ? false : values.includes(null) ? null : true;
    }
    const compare = splitCompare(t);
    if (!compare) return null;
    const op = norm(compare[1]);
    const left = evalValue(compare[0], env, consts);
    const right = evalValue(compare[2], env, consts);
    if (!left || !right) return null;
    if (isCrd(left) || isCrd(right)) {
        if (!isCrd(left) || !isCrd(right) || left.base !== right.base || (op !== '=' && op !== '!=')) return null;
        const same = left.dx === right.dx && left.dy === right.dy && left.dz === right.dz;
        return op === '=' ? same : !same;
    }
    const difference = combine(left, right, -1);
    return isKnown(difference) ? holds(difference.c, op, 0) : null;
}

/** The proc calls of a statement, with their argument texts (`~name(args)` or a bare `~name`). */
function callsIn(text: string): { name: string; args: string[] }[] {
    const out: { name: string; args: string[] }[] = [];
    for (const match of text.matchAll(/~(\.?[A-Za-z0-9_]+)/g)) {
        let at = match.index + match[0].length;
        while (text[at] === ' ') at += 1;
        let args: string[] = [];
        if (text[at] === '(') {
            let depth = 0;
            let quoted = false;
            for (let end = at; end < text.length; end += 1) {
                if (text[end] === '"') quoted = !quoted;
                if (quoted) continue;
                if (text[end] === '(') depth += 1;
                else if (text[end] === ')') {
                    depth -= 1;
                    if (depth === 0) {
                        args = splitArgs(text.slice(at + 1, end));
                        break;
                    }
                }
            }
        }
        out.push({ name: match[1], args });
    }
    return out;
}

/** The move of one statement's text: its own move command, or that of the procs it calls. */
function textMove(index: Rs2Index, text: string, env: Env = new Map(), depth = 0): Move {
    if (MOVES.test(text)) return ALWAYS_MOVE;
    let guarded: Move = NO_MOVE;
    for (const call of callsIn(text)) {
        const found = procMove(index, call.name, call.args.map((arg) => evalValue(arg, env, index.consts)), depth);
        if (found.kind === 'always') return found;
        if (found.kind === 'guarded' && guarded.kind === 'none') guarded = found;
    }
    return guarded;
}

const showValue = (value: Val | undefined) => (value === undefined ? 'u' : JSON.stringify(value));

/** The move of the proc `name` called with `args` (memoised per index). A recursive call reads as no move. */
function procMove(index: Rs2Index, name: string, args: readonly (Val | undefined)[], depth: number): Move {
    if (depth > MAX_CALL_DEPTH || !procReach(index, name).moves) return NO_MOVE;
    const memo = (index.moves ??= new Map());
    const key = `${name}(${args.map(showValue).join(',')})`;
    const known = memo.get(key);
    if (known) return known;
    memo.set(key, NO_MOVE);
    const blocks = index.byName.get(tag('proc', name)) ?? [];
    const moves = blocks.map((block) => blockMove(index, block, name, args, depth));
    let found: Move = NO_MOVE;
    if (blocks.length === 1) found = moves[0];
    else if (moves.some((move) => move.kind !== 'none')) {
        found = { kind: 'guarded', source: here(blocks[0], blocks[0].span.first), reason: `proc ${name} is defined more than once` };
    }
    memo.set(key, found);
    return found;
}

type Moved = Set<boolean>;
type Walk = { any: boolean; guard: { source: string; reason?: string } | null; jumping: Set<Rs2Block> };

const unite = (...sets: Moved[]): Moved => new Set(sets.flatMap((set) => [...set]));

/**
 * Every way through `nodes`, as the set of "has moved" values of the ways that fall out of the end (`fall`) and of
 * those that return (`exit`). A condition `env` decides takes one way. The first place where ways part (an
 * undecided condition, or an early return) is the guard.
 */
function walkNodes(
    index: Rs2Index, block: Rs2Block, nodes: readonly Tree[], entry: Moved, walk: Walk, site: string | null, env: Env, depth: number,
): { fall: Moved; exit: Moved } {
    let cur: Moved = new Set(entry);
    const exit: Moved = new Set();
    const note = (source: string, reason?: string) => {
        walk.guard ??= { source, reason };
    };
    const part = (...sets: Moved[]) => unite(...sets).size > 1;
    const inner = (body: readonly Tree[], from: Moved, source: string | null, scope: Env) => walkNodes(index, block, body, from, walk, source, scope, depth);
    for (const node of nodes) {
        if (cur.size === 0) break;
        // Every way through has moved: nothing later can change the verdict.
        if (cur.size === 1 && cur.has(true)) break;
        const source = here(block, node.line);
        if (node.kind === 'stmt') {
            if (/^return\b/.test(node.text)) {
                if (cur.has(false)) note(site ?? source);
                cur.forEach((moved) => exit.add(moved));
                cur = new Set();
                continue;
            }
            const jump = /^@([A-Za-z0-9_]+)\s*(?:\((.*)\))?$/s.exec(node.text);
            if (jump) {
                // A jump does not come back: the script ends where the label ends. Its arguments are not followed.
                const targets = index.byName.get(tag('label', jump[1])) ?? [];
                let tree: Tree[] | null = null;
                if (targets.length === 1 && !walk.jumping.has(targets[0])) {
                    try {
                        tree = parseTree(targets[0].span.file, targets[0].body);
                    } catch {
                        tree = null;
                    }
                }
                if (tree) {
                    walk.jumping.add(targets[0]);
                    const done = walkNodes(index, targets[0], tree, cur, walk, site ?? source, new Map(), depth);
                    walk.jumping.delete(targets[0]);
                    unite(done.fall, done.exit).forEach((moved) => exit.add(moved));
                } else {
                    // A label the analysis cannot follow: no move is counted on this way.
                    cur.forEach((moved) => exit.add(moved));
                }
                cur = new Set();
                continue;
            }
            const found = textMove(index, node.text, env, depth);
            const assign = /^(?:def_[a-z]+\s+)?(\$[A-Za-z0-9_]+)\s*=\s*(.+)$/s.exec(node.text);
            if (assign) {
                const value = evalValue(assign[2], env, index.consts);
                if (value) env.set(assign[1], value);
                else env.delete(assign[1]);
            }
            if (found.kind === 'none') continue;
            walk.any = true;
            if (found.kind === 'always') cur = new Set([true]);
            else {
                note(found.source, found.reason);
                cur = new Set(cur.has(false) ? [true, false] : [true]);
                // The player may have moved: coordinates read before this call no longer describe `coord`.
                env.clear();
            }
        } else if (node.kind === 'if') {
            const verdict = evalGuard(node.cond, env, index.consts);
            if (verdict !== null) {
                const taken = inner(verdict ? node.then : node.els, cur, site, env);
                cur = taken.fall;
                taken.exit.forEach((moved) => exit.add(moved));
                continue;
            }
            const taken = inner(node.then, cur, source, new Map(env));
            const other = node.els.length > 0 ? inner(node.els, cur, source, new Map(env)) : { fall: new Set(cur), exit: new Set<boolean>() };
            if (part(taken.fall, taken.exit, other.fall, other.exit)) note(source);
            cur = unite(taken.fall, other.fall);
            unite(taken.exit, other.exit).forEach((moved) => exit.add(moved));
            env.clear();
        } else if (node.kind === 'while') {
            const body = inner(node.body, cur, source, new Map(env));
            if (part(cur, body.fall, body.exit)) note(source);
            cur = unite(cur, body.fall);
            body.exit.forEach((moved) => exit.add(moved));
            env.clear();
        } else {
            const bodies = node.cases.map((entry) => inner(entry.body, cur, source, new Map(env)));
            const defaulted = node.cases.some((entry) => entry.labels.includes('default'));
            const all = [...bodies.flatMap((body) => [body.fall, body.exit]), ...(defaulted ? [] : [cur])];
            if (part(...all)) note(source);
            cur = unite(...bodies.map((body) => body.fall), ...(defaulted ? [] : [cur]));
            bodies.forEach((body) => body.exit.forEach((moved) => exit.add(moved)));
            env.clear();
        }
    }
    return { fall: cur, exit };
}

/** The move of one proc block called with `args`, from its first statement to every way it ends. */
function blockMove(index: Rs2Index, block: Rs2Block, name: string, args: readonly (Val | undefined)[], depth: number): Move {
    let tree: Tree[];
    try {
        tree = parseTree(block.span.file, block.body);
    } catch (error) {
        if (!textReach(index, bodyText(block)).moves) return NO_MOVE;
        return { kind: 'guarded', source: here(block, block.span.first), reason: (error as Error).message.replace(/^\S+:\d+:\s/, '') };
    }
    const params = [...block.params.matchAll(/(\w+)\s+(\$\w+)/g)];
    const env: Env = new Map();
    if (params.length === args.length) {
        params.forEach((param, at) => {
            const value = args[at];
            if (value) env.set(param[2], value);
        });
    }
    const walk: Walk = { any: false, guard: null, jumping: new Set() };
    const done = walkNodes(index, block, tree, new Set([false]), walk, null, env, depth + 1);
    if (!walk.any) return NO_MOVE;
    if (!unite(done.fall, done.exit).has(false)) return ALWAYS_MOVE;
    return {
        kind: 'guarded',
        source: walk.guard?.source ?? here(block, block.span.first),
        reason: walk.guard?.reason ?? `the move in proc ${name} depends on a condition this analysis does not interpret`,
    };
}

/**
 * The move of a skipped block of the handler itself: a move on every way through it counts (an `if` needs both
 * branches, a `switch` a default). A conditional move of the handler itself proves nothing and is no move; a call
 * to a proc whose move is guarded is named.
 */
function treeMove(index: Rs2Index, nodes: readonly Tree[]): Move {
    const both = (moves: Move[]): Move => {
        if (moves.every((move) => move.kind === 'always')) return ALWAYS_MOVE;
        return moves.every((move) => move.kind !== 'none') ? moves.find((move) => move.kind === 'guarded')! : NO_MOVE;
    };
    let guarded: Move = NO_MOVE;
    for (const node of nodes) {
        let found: Move = NO_MOVE;
        if (node.kind === 'stmt') found = textMove(index, node.text);
        else if (node.kind === 'if') {
            if (node.els.length > 0) found = both([treeMove(index, node.then), treeMove(index, node.els)]);
        } else if (node.kind === 'switch') {
            if (node.cases.some((entry) => entry.labels.includes('default'))) found = both(node.cases.map((entry) => treeMove(index, entry.body)));
        }
        if (found.kind === 'always') return found;
        if (found.kind === 'guarded' && guarded.kind === 'none') guarded = found;
    }
    return guarded;
}

function treeChanges(index: Rs2Index, nodes: readonly Tree[], into: Set<string>) {
    const add = (text: string) => textReach(index, text).changes.forEach((key) => into.add(key));
    for (const node of nodes) {
        if (node.kind === 'stmt') add(node.text);
        else if (node.kind === 'if') {
            add(node.cond);
            treeChanges(index, node.then, into);
            treeChanges(index, node.els, into);
        } else if (node.kind === 'while') {
            add(node.cond);
            treeChanges(index, node.body, into);
        } else {
            add(node.subject);
            for (const entry of node.cases) treeChanges(index, entry.body, into);
        }
    }
}

function noteChanges(state: State, changes: Iterable<string>, source: string) {
    for (const key of changes) {
        if (!state.changed.has(key)) state.changed.set(key, source);
        if (key.startsWith('varp:')) state.overwritten.set(key.slice('varp:'.length), source);
    }
}

/** A statement the analysis does not interpret: remember what it may change, and whether it moves the player. */
function absorbText(state: State, index: Rs2Index, text: string, source: string) {
    noteChanges(state, textReach(index, text).changes, source);
    const move = textMove(index, text);
    if (move.kind === 'always') state.moves = true;
    else if (move.kind === 'guarded') state.guarded ??= { source: move.source, reason: move.reason };
}

/** A block the analysis skips (it neither plays a dialogue nor writes a variable). */
function absorbTree(live: readonly State[], index: Rs2Index, nodes: readonly Tree[], source: string) {
    const changes = new Set<string>();
    treeChanges(index, nodes, changes);
    const move = treeMove(index, nodes);
    for (const state of live) {
        noteChanges(state, changes, source);
        if (move.kind === 'always') state.moves = true;
        else if (move.kind === 'guarded') state.guarded ??= { source: move.source, reason: move.reason };
    }
}

/** Visible text of a dialogue string: the anim tag and colour tags removed, `|` as a line break. */
function pageLines(text: string): string[] {
    return text.replace(/^<p,[A-Za-z_0-9]+>/, '').replace(/@[A-Za-z0-9_]+@/g, '').split('|')
        .map((line) => line.replace(/\s+/g, ' ').trim()).filter(Boolean);
}

function interesting(nodes: readonly Tree[], index: Rs2Index): boolean {
    return nodes.some((node) => {
        if (node.kind === 'stmt') {
            const text = node.text;
            if (/^return\b/.test(text) || text.startsWith('@') || /^%[A-Za-z0-9_]+\s*=/.test(text)) return true;
            const call = /~(\.?[A-Za-z0-9_]+)\s*\(/.exec(text);
            return !!call && index.dialogue.has(call[1]);
        }
        if (node.kind === 'if') return interesting(node.then, index) || interesting(node.els, index);
        if (node.kind === 'while') return interesting(node.body, index);
        return node.cases.some((entry) => interesting(entry.body, index));
    });
}

function splitArgs(text: string): string[] {
    return text.trim() === '' ? [] : splitTop(text, ',');
}

function run(nodes: readonly Tree[], states: State[], block: Rs2Block, ctx: Context): State[] {
    let live = states;
    for (const node of nodes) {
        if (live.length === 0) return live;
        if (live.length + ctx.finished.length > MAX_STATES) {
            ctx.finished.push(...live.map((state) => poison(state, here(block, 'line' in node ? node.line : 0), 'too many dialogue paths')));
            return [];
        }
        const source = here(block, node.line);
        if (node.kind === 'if') {
            live = runIf(node, live, block, ctx);
        } else if (node.kind === 'while') {
            if (interesting(node.body, ctx.index)) {
                const make = playsDialogue(node.body, ctx.index)
                    ? (state: State) => poisonDialogue(state, source, 'loops are not supported', ctx)
                    : (state: State) => poison(state, source, 'loops are not supported');
                ctx.finished.push(...live.map(make));
                return [];
            }
            absorbTree(live, ctx.index, [node], source);
        } else if (node.kind === 'switch') {
            live = runSwitch(node, live, block, ctx);
        } else {
            live = runStatement(node.text, node.line, live, block, ctx);
        }
    }
    return live;
}

function poison(state: State, source: string, reason: string): State {
    return { ...state, poison: state.poison ?? { source, reason } };
}

/** A path that reaches a dialogue this analysis cannot read: it still counts as a dialogue path. */
function poisonDialogue(state: State, source: string, reason: string, ctx: Context): State {
    return poison({ ...state, first: state.first ?? { requires: [...state.requires], arm: armSpan(state, ctx) } }, source, reason);
}

/** Whether `nodes` call a page or choice proc directly. */
function playsDialogue(nodes: readonly Tree[], index: Rs2Index): boolean {
    return nodes.some((node) => {
        if (node.kind === 'stmt') {
            const call = /~(\.?[A-Za-z0-9_]+)\s*\(/.exec(node.text);
            return !!call && index.dialogue.has(call[1]);
        }
        if (node.kind === 'if') return playsDialogue(node.then, index) || playsDialogue(node.els, index);
        if (node.kind === 'while') return playsDialogue(node.body, index);
        return node.cases.some((entry) => playsDialogue(entry.body, index));
    });
}

type Settled = { poison: string } | { falsified: boolean; open: Atom[] };

function describe(atom: Atom): string {
    switch (atom.kind) {
        case 'varp': return `%${atom.name} ${atom.op} ${atom.value}`;
        case 'side': return `the player's ${atom.axis} side of the loc`;
        case 'npc_near': return `npc_find(coord, ${atom.npc}, ${atom.radius}, 0)`;
        case 'membership': return `map_members = ${atom.members}`;
        case 'axis_match': return `check_axis(coord, loc_coord, loc_angle) = ${atom.matches}`;
        case 'unknown': return atom.text;
        case 'not': return 'a negated condition';
    }
}

/**
 * The atoms of one condition against what the path already did. A variable the path wrote is decided by the
 * written value (a write this analysis cannot read, or a fact an opaque statement may have changed, is a poison:
 * the condition no longer describes the click's first state). `falsified`: some atom is false, so the conjunction
 * is. `open`: the atoms that remain facts about the first state.
 */
function settle(state: State, atoms: readonly Atom[]): Settled {
    const open: Atom[] = [];
    let stale: string | null = null;
    let falsified = false;
    for (const atom of atoms) {
        if (atom.kind === 'varp') {
            const overwritten = state.overwritten.get(atom.name);
            if (overwritten) {
                stale ??= `${describe(atom)} is tested after ${overwritten} changed it, which this analysis does not model`;
                continue;
            }
        }
        const write = atom.kind === 'varp' ? state.writes.filter((entry) => entry.varp === atom.name).at(-1) : undefined;
        if (write && atom.kind === 'varp') {
            if (write.value === null) stale ??= `${describe(atom)} is tested after ${write.source} wrote it with a value this analysis cannot read`;
            else if (!holds(write.value, atom.op, atom.value)) falsified = true;
            continue;
        }
        const key = atom.kind === 'varp' ? `varp:${atom.name}` : atom.kind === 'side' || atom.kind === 'axis_match' ? 'pos' : atom.kind === 'npc_near' ? 'npc' : null;
        const changedAt = key ? state.changed.get(key) : undefined;
        if (changedAt) stale ??= `${describe(atom)} is tested after ${changedAt} changed it, which this analysis does not model`;
        else open.push(atom);
    }
    if (falsified) return { falsified: true, open: [] };
    return stale ? { poison: stale } : { falsified: false, open };
}

function runIf(node: Extract<Tree, { kind: 'if' }>, live: State[], block: Rs2Block, ctx: Context): State[] {
    const source = here(block, node.line);
    const arm = { block, line: node.line, end: node.end };
    const out: State[] = [];
    const branch = (states: State[], nodes: readonly Tree[]) => {
        const entered = states.map((state) => ({ ...clone(state), arms: [...state.arms, arm] }));
        for (const state of run(nodes, entered, block, ctx)) out.push({ ...state, arms: state.arms.slice(0, -1) });
    };
    const concrete = live.map((state) => evalConcrete(node.cond, ctx.index, state.vars));
    const known = concrete.filter((value) => value !== null).length;
    if (known === live.length) {
        branch(live.filter((_, at) => concrete[at] === true), node.then);
        branch(live.filter((_, at) => concrete[at] === false), node.els);
        return out;
    }
    if (known > 0) {
        ctx.finished.push(...live.map((state) => poison(state, source, 'condition mixes known and unknown operands')));
        return [];
    }
    if (!interesting(node.then, ctx.index) && !interesting(node.els, ctx.index)) {
        absorbTree(live, ctx.index, [node], source);
        return live;
    }
    const atoms = conjunction(node.cond, ctx.index, source);
    for (const state of live) {
        const verdict = settle(state, atoms);
        if ('poison' in verdict) {
            ctx.finished.push(poisonDialogue(state, source, verdict.poison, ctx));
            continue;
        }
        const enter = (extra: Atom[], nodes: readonly Tree[]) => {
            const entered = { ...clone(state), requires: [...state.requires, ...extra] };
            if (satisfiable(entered.requires)) branch([entered], nodes);
        };
        if (!verdict.falsified) enter(verdict.open, node.then);
        if (verdict.falsified) enter([], node.els);
        else if (verdict.open.length > 0) enter([negate(verdict.open)], node.els);
    }
    return out;
}

function runSwitch(node: Extract<Tree, { kind: 'switch' }>, live: State[], block: Rs2Block, ctx: Context): State[] {
    const source = here(block, node.line);
    const choice = /^~(\.?[A-Za-z0-9_]+)\s*\((.*)\)$/s.exec(node.subject);
    const pick = (value: number, state: State) => {
        const wanted = node.cases.find((entry) => entry.labels.some((label) => intValue(label, ctx.index.consts) === value))
            ?? node.cases.find((entry) => entry.labels.includes('default'));
        return wanted ? run(wanted.body, [state], block, ctx) : [state];
    };
    const out: State[] = [];
    if (choice && ctx.index.dialogue.get(choice[1])?.kind === 'choice') {
        for (const forked of live.flatMap((state) => forkChoice(state, choice[1], choice[2], node.line, block, ctx))) {
            out.push(...pick(forked.value, forked.state));
        }
        return out;
    }
    if (!node.cases.some((entry) => interesting(entry.body, ctx.index))) {
        absorbTree(live, ctx.index, [node], source);
        return live;
    }
    for (const state of live) {
        const value = intValue(node.subject, ctx.index.consts, state.vars);
        if (value !== undefined) out.push(...pick(value, state));
        else if (node.cases.some((entry) => playsDialogue(entry.body, ctx.index))) {
            ctx.finished.push(poisonDialogue(state, source, `unsupported switch subject ${node.subject}`, ctx));
        } else ctx.finished.push(poison(state, source, `unsupported switch subject ${node.subject}`));
    }
    return out;
}

type Forked = { state: State; value: number };

/** One state per option of a choice proc; a choice this analysis cannot read ends the path with a poison. */
function forkChoice(state: State, proc: string, argText: string, line: number, block: Rs2Block, ctx: Context): Forked[] {
    const source = here(block, line);
    const spec = ctx.index.dialogue.get(proc);
    const args = splitArgs(argText);
    if (spec?.kind !== 'choice') return [];
    const options: string[] = [];
    const values: number[] = [];
    for (let at = 0; at < spec.options; at += 1) {
        const text = stringValue(args[2 * at] ?? '', state.vars);
        const value = intValue(args[2 * at + 1] ?? '', ctx.index.consts, state.vars);
        if (text === null || value === undefined) {
            ctx.finished.push(poisonDialogue(state, source, 'a choice option or its value is not a literal', ctx));
            return [];
        }
        options.push(pageLines(text).join(' '));
        values.push(value);
    }
    return options.map((_, pick) => {
        const next = clone(state);
        next.steps.push({ kind: 'choice', options, pick, value: values[pick], source });
        next.moves = false;
        next.first ??= { requires: [...state.requires], arm: armSpan(state, ctx) };
        return { state: next, value: values[pick] };
    });
}

/** The innermost `if` of the handler itself that the path is inside (a label's own `if`s do not count). */
const armSpan = (state: State, ctx: Context) => {
    const arm = state.arms.filter((entry) => entry.block === ctx.handler).at(-1);
    return arm ? `${arm.block.span.file}:${arm.line}-${arm.end}` : '';
};

function runStatement(text: string, line: number, live: State[], block: Rs2Block, ctx: Context): State[] {
    const source = here(block, line);
    if (/^return\b/.test(text)) {
        ctx.finished.push(...live);
        return [];
    }
    let match = /^@([A-Za-z0-9_]+)\s*(?:\((.*)\))?$/s.exec(text);
    if (match) return jump(match[1], splitArgs(match[2] ?? ''), line, live, block, ctx);
    match = /^~(\.?[A-Za-z0-9_]+)\s*(?:\((.*)\))?$/s.exec(text);
    if (match) return callProc(match[1], match[2] ?? '', line, live, block, ctx);
    match = /^(?:def_[a-z]+\s+)?(\$[A-Za-z0-9_]+)\s*=\s*(.+)$/s.exec(text);
    if (match) {
        const choice = /^~(\.?[A-Za-z0-9_]+)\s*\((.*)\)$/s.exec(match[2]);
        if (choice && ctx.index.dialogue.get(choice[1])?.kind === 'choice') {
            const name = match[1];
            return live.flatMap((state) => forkChoice(state, choice[1], choice[2], line, block, ctx)).map((forked) => {
                forked.state.vars.set(name, forked.value);
                return forked.state;
            });
        }
        for (const state of live) {
            const value = intValue(match[2], ctx.index.consts, state.vars) ?? stringValue(match[2], state.vars);
            if (value === undefined || value === null) state.vars.delete(match[1]);
            else state.vars.set(match[1], value);
            absorbText(state, ctx.index, match[2], source);
        }
        return live;
    }
    match = /^%([A-Za-z0-9_]+)\s*=\s*(.+)$/s.exec(text);
    if (match) {
        for (const state of live) {
            state.overwritten.delete(match[1]);
            state.writes.push({ varp: match[1], value: intValue(match[2], ctx.index.consts) ?? null, source });
            absorbText(state, ctx.index, match[2], source);
        }
        return live;
    }
    for (const state of live) absorbText(state, ctx.index, text, source);
    return live;
}

function callProc(name: string, argText: string, line: number, live: State[], block: Rs2Block, ctx: Context): State[] {
    const source = here(block, line);
    const spec = ctx.index.dialogue.get(name);
    if (spec?.kind === 'choice') {
        return live.flatMap((state) => forkChoice(state, name, argText, line, block, ctx)).map((forked) => forked.state);
    }
    if (spec?.kind === 'other') {
        ctx.finished.push(...live.map((state) => poisonDialogue(state, source, `${name} opens a dialogue interface this analysis does not read`, ctx)));
        return [];
    }
    if (spec?.kind !== 'page') {
        for (const state of live) absorbText(state, ctx.index, `~${name}(${argText})`, source);
        return live;
    }
    const kept: State[] = [];
    for (const state of live) {
        const text = stringValue(splitArgs(argText)[spec.textArg] ?? '', state.vars);
        if (text === null) {
            ctx.finished.push(poisonDialogue(state, source, `the text of ${name} is not a string literal`, ctx));
            continue;
        }
        state.steps.push({ kind: 'page', page: { speaker: spec.speaker, lines: pageLines(text), source } });
        state.moves = false;
        state.guarded = null;
        state.first ??= { requires: [...state.requires], arm: armSpan(state, ctx) };
        kept.push(state);
    }
    return kept;
}

function jump(label: string, args: string[], line: number, live: State[], block: Rs2Block, ctx: Context): State[] {
    const source = here(block, line);
    const targets = ctx.index.byName.get(tag('label', label)) ?? [];
    if (targets.length !== 1 || ctx.trail.length >= MAX_JUMP_DEPTH || ctx.trail.includes(label)) {
        const reason = targets.length !== 1 ? `label ${label} is not defined exactly once` : `label ${label} jumps in a cycle`;
        ctx.finished.push(...live.map((state) => poison(state, source, reason)));
        return [];
    }
    const target = targets[0];
    const params = [...target.params.matchAll(/(\w+)\s+(\$\w+)/g)].map((param) => ({ type: param[1], name: param[2] }));
    const entered = live.map((state) => {
        const next = clone(state);
        const vars = new Map<string, Value>();
        params.forEach((param, at) => {
            const text = (args[at] ?? '').trim();
            const value = param.type === 'label' && /^[A-Za-z0-9_]+$/.test(text)
                ? text
                : param.type === 'string' ? stringValue(text, state.vars) : intValue(text, ctx.index.consts, state.vars);
            if (value !== undefined && value !== null) vars.set(param.name, value);
        });
        next.vars = vars;
        return next;
    });
    let tree: Tree[];
    try {
        tree = parseTree(target.span.file, target.body);
    } catch (error) {
        ctx.finished.push(...live.map((state) => poison(state, source, (error as Error).message)));
        return [];
    }
    ctx.trail.push(label);
    const rest = run(tree, entered, target, ctx);
    ctx.trail.pop();
    // A jump does not come back: the script ends where the label ends.
    ctx.finished.push(...rest);
    return [];
}

/** Every way `block` can run, as paths. */
export function runHandler(index: Rs2Index, block: Rs2Block): Path[] {
    const ctx: Context = { index, handler: block, finished: [], trail: [] };
    let tree: Tree[];
    try {
        tree = parseTree(block.span.file, block.body);
    } catch (error) {
        return [{
            requires: [], steps: [], writes: [], first: null, moves: false, changed: new Map(), overwritten: new Map(), guarded: null,
            poison: { source: block.span.file, reason: (error as Error).message },
        }];
    }
    const start: State = {
        requires: [], steps: [], writes: [], first: null, moves: false, changed: new Map(), overwritten: new Map(), guarded: null, poison: null,
        vars: new Map(), arms: [],
    };
    const rest = run(tree, [start], block, ctx);
    return [...ctx.finished, ...rest].map(({ requires, steps, writes, first, moves, changed, overwritten, guarded, poison }) => ({
        requires, steps, writes, first, moves, changed, overwritten, guarded, poison,
    }));
}

// ---- what the first click proves about the next --------------------------------------------------------------

type Tri = boolean | null;
type Bound = { lo: number; hi: number; out: Set<number> };
/** What is known at the start of a click: variable bounds, spatial tests and membership. */
type Facts = {
    bounds: Map<string, Bound>;
    near: { npc: string; radius: number }[];
    away: { npc: string; radius: number }[];
    flags: Map<'membership' | 'axis_match', boolean>;
    said: Map<string, boolean>;
    /** Conjunctions known not to hold as a whole (at least one atom is false). */
    groups: Atom[][];
    broken: boolean;
};

const keyOf = (atom: Extract<Atom, { kind: 'varp' | 'side' }>) => (atom.kind === 'varp' ? `%${atom.name}` : `side:${atom.axis}`);
// A side test compares the player's coordinate with the loc's, so it is a test of the difference with zero.
const valueOf = (atom: Extract<Atom, { kind: 'varp' | 'side' }>) => (atom.kind === 'varp' ? atom.value : 0);

function tighten(facts: Facts, key: string, op: Cmp, value: number) {
    const bound = facts.bounds.get(key) ?? { lo: Number.NEGATIVE_INFINITY, hi: Number.POSITIVE_INFINITY, out: new Set<number>() };
    facts.bounds.set(key, bound);
    if (op === '=') {
        bound.lo = Math.max(bound.lo, value);
        bound.hi = Math.min(bound.hi, value);
    } else if (op === '!=') bound.out.add(value);
    else if (op === '<') bound.hi = Math.min(bound.hi, value - 1);
    else if (op === '<=') bound.hi = Math.min(bound.hi, value);
    else if (op === '>') bound.lo = Math.max(bound.lo, value + 1);
    else bound.lo = Math.max(bound.lo, value);
    if (bound.lo > bound.hi || (bound.lo === bound.hi && bound.out.has(bound.lo))) facts.broken = true;
}

function compare(bound: Bound | undefined, op: Cmp, value: number): Tri {
    const lo = bound?.lo ?? Number.NEGATIVE_INFINITY;
    const hi = bound?.hi ?? Number.POSITIVE_INFINITY;
    const impossible = value < lo || value > hi || (bound?.out.has(value) ?? false);
    switch (op) {
        case '=': return lo === hi && lo === value ? true : impossible ? false : null;
        case '!=': return impossible ? true : lo === hi && lo === value ? false : null;
        case '<': return hi < value ? true : lo >= value ? false : null;
        case '<=': return hi <= value ? true : lo > value ? false : null;
        case '>': return lo > value ? true : hi <= value ? false : null;
        case '>=': return lo >= value ? true : hi < value ? false : null;
    }
}

/** `atom` under `facts`: true or false when the facts decide it, `null` when they do not. */
function evaluate(atom: Atom, facts: Facts): Tri {
    switch (atom.kind) {
        case 'varp':
        case 'side':
            return compare(facts.bounds.get(keyOf(atom)), atom.op, valueOf(atom));
        case 'membership':
        case 'axis_match': {
            const value = facts.flags.get(atom.kind);
            return value === undefined ? null : value === (atom.kind === 'membership' ? atom.members : atom.matches);
        }
        case 'npc_near':
            if (facts.near.some((fact) => fact.npc === atom.npc && fact.radius <= atom.radius)) return true;
            if (facts.away.some((fact) => fact.npc === atom.npc && fact.radius >= atom.radius)) return false;
            return null;
        case 'unknown':
            return facts.said.get(atom.text) ?? null;
        case 'not': {
            const values = atom.all.map((inner) => evaluate(inner, facts));
            if (values.every((value) => value === true)) return false;
            if (values.some((value) => value === false)) return true;
            return null;
        }
    }
}

/** Add `atom` (or, with `truth` false, its negation) to what is known. */
function assume(facts: Facts, atom: Atom, truth = true) {
    switch (atom.kind) {
        case 'varp':
        case 'side':
            tighten(facts, keyOf(atom), truth ? atom.op : flip[atom.op], valueOf(atom));
            break;
        case 'membership':
        case 'axis_match': {
            const value = (atom.kind === 'membership' ? atom.members : atom.matches) === truth;
            const previous = facts.flags.get(atom.kind);
            if (previous !== undefined && previous !== value) facts.broken = true;
            facts.flags.set(atom.kind, value);
            break;
        }
        case 'npc_near':
            (truth ? facts.near : facts.away).push({ npc: atom.npc, radius: atom.radius });
            break;
        case 'unknown':
            facts.said.set(atom.text, truth);
            break;
        case 'not':
            if (!truth) atom.all.forEach((inner) => assume(facts, inner, true));
            else if (atom.all.length === 1) assume(facts, atom.all[0], false);
            else facts.groups.push(atom.all);
    }
}

/** A conjunction known to fail with one undecided atom and the rest true makes that atom false. */
function propagate(facts: Facts) {
    let again = true;
    while (again && !facts.broken) {
        again = false;
        const pending = facts.groups;
        facts.groups = [];
        for (const group of pending) {
            const values = group.map((atom) => evaluate(atom, facts));
            if (values.includes(false)) continue;
            const open = values.flatMap((value, at) => (value === null ? [at] : []));
            if (open.length === 0) facts.broken = true;
            else if (open.length === 1) {
                assume(facts, group[open[0]], false);
                again = true;
            } else facts.groups.push(group);
        }
    }
}

/**
 * What holds at the start of the next click once `path` has run: the conditions it passed, except those on a
 * variable it wrote or a fact an opaque statement may have changed, plus the values it wrote. `null` when those
 * contradict each other. The side of the loc the player clicks from stays: the navigation starts the leg again,
 * and the leg approaches the loc from the same side however far the dialogue moved the player.
 */
function factsAfter(path: Path): Facts | null {
    const written = new Map<string, Write>(path.writes.map((write): [string, Write] => [write.varp, write]));
    const stale = (atom: Atom): boolean => {
        switch (atom.kind) {
            case 'varp': return written.has(atom.name) || path.changed.has(`varp:${atom.name}`);
            case 'side': return false;
            case 'npc_near': return path.changed.has('npc');
            case 'membership': return false;
            case 'axis_match': return path.changed.has('pos');
            case 'not': return atom.all.some(stale);
            case 'unknown': return false;
        }
    };
    const facts: Facts = { bounds: new Map(), near: [], away: [], flags: new Map(), said: new Map(), groups: [], broken: false };
    for (const atom of path.requires) if (!stale(atom)) assume(facts, atom);
    for (const write of written.values()) if (write.value !== null && !path.overwritten.has(write.varp)) tighten(facts, `%${write.varp}`, '=', write.value);
    propagate(facts);
    return facts.broken ? null : facts;
}

/**
 * Whether the click after `path` crosses. Every way the handler can run is a path of `paths`. Those that the facts
 * after `path` exclude do not matter; every other one must be decided by the facts (a condition the facts leave
 * open is a dependence the analysis cannot resolve) and the decided one must play no dialogue, be readable and
 * run the move work.
 */
function crossesNextClick(path: Path, paths: readonly Path[]): boolean {
    const facts = factsAfter(path);
    if (!facts) return false;
    // A path the facts leave to run, with its decided conditions, whose only move is guarded inside a called proc:
    // the crossing depends on a condition this analysis does not interpret.
    for (const other of paths) {
        if (!other.guarded || other.moves || other.poison || other.first) continue;
        const values = other.requires.map((atom) => evaluate(atom, facts));
        if (!values.includes(false) && !values.includes(null)) throw new Error(`${other.guarded.source}: ${other.guarded.reason}`);
    }
    let crossing = false;
    for (const other of paths) {
        const values = other.requires.map((atom) => evaluate(atom, facts));
        if (values.includes(false)) continue;
        if (values.includes(null) || other.poison || other.first || !other.moves) return false;
        crossing = true;
    }
    return crossing;
}

// ---- verdicts -----------------------------------------------------------------------------------------------

/** One way of answering the dialogue of an arm that ends in the crossing. */
export type Answer = {
    steps: Step[];
    /** The variables the answer's path writes: its interpreted effects. */
    writes: Write[];
    /** The conditions the path passes after the arm's own (later conditions of the handler or its labels). */
    when: Atom[];
    unless: Atom[][];
    /** `crosses`: the same click crosses. `click_again`: the next click does, as the facts after the answer show. */
    then: 'crosses' | 'click_again';
    retry?: ChanceRetry;
};

export type Arm = {
    when: Atom[];
    unless: Atom[][];
    arm: string;
    /** Every answer that lets the crossing happen; none when no answer does. */
    answers: Answer[];
};

const split = (atoms: readonly Atom[]) => ({
    when: atoms.filter((atom) => atom.kind !== 'not'),
    unless: atoms.flatMap((atom) => (atom.kind === 'not' ? [atom.all] : [])),
});


const CHANCE_ROLL = /^stat_random\s*\(\s*[a-z_]+\s*,\s*-?\d+\s*,\s*-?\d+\s*\)\s*=\s*(?:false|\^false)$/;
const HELD_EXCLUSION = /^inv_total\s*\(\s*inv\s*,\s*[A-Za-z0-9_]+\s*\)\s*>\s*0$/;
const PROGRESS_GUARD = /^%([A-Za-z0-9_]+)\s*=\s*(?:\^[A-Za-z0-9_]+|-?\d+)$/;
const PROGRESS_WRITE = /^%([A-Za-z0-9_]+)\s*=\s*(?:\^[A-Za-z0-9_]+|-?\d+)$/;
const CHANCE_PRESENTATION = /^(?:mes|say|anim|sound_synth|facesquare|p_delay)\s*\(|^p_arrivedelay$|^p_stopaction$/;
const CHANCE_MOVE = /^(?:p_teleport|p_telejump|p_exactmove|~forcemove)\s*\(/;

function extractChanceRetry(node: Extract<Tree, { kind: 'if' }>, block: Rs2Block): ChanceRetry | null {
    if (node.els.length > 0 || !CHANCE_ROLL.test(node.cond.trim()) || node.then.length === 0) return null;
    const last = node.then.at(-1);
    if (!last || last.kind !== 'stmt' || !/^return\b/.test(last.text)) return null;
    const messages: string[] = [];
    let damage = 0;
    for (const stmt of node.then.slice(0, -1)) {
        if (stmt.kind !== 'stmt') return null;
        const mes = /^mes\s*\(\s*"([^"\\]*)"\s*\)$/.exec(stmt.text);
        if (mes) {
            if (mes[1].length > 0) messages.push(mes[1]);
            continue;
        }
        const dmg = /^~damage_self\s*\(\s*(\d+)\s*\)$/.exec(stmt.text);
        if (dmg) {
            damage = Math.max(damage, Number(dmg[1]));
            continue;
        }
        if (CHANCE_PRESENTATION.test(stmt.text)) continue;
        return null;
    }
    if (messages.length === 0) return null;
    return { failure_messages: messages, failure_damage: damage, source: here(block, node.line) };
}

function isHeldExclusion(node: Extract<Tree, { kind: 'if' }>, index: Rs2Index): boolean {
    if (node.els.length > 0 || !HELD_EXCLUSION.test(node.cond.trim()) || node.then.length === 0) return false;
    const last = node.then.at(-1);
    return !!last && last.kind === 'stmt' && /^return\b/.test(last.text) && treeMove(index, node.then).kind === 'none';
}

function isProgressWrite(node: Extract<Tree, { kind: 'if' }>): boolean {
    const guard = PROGRESS_GUARD.exec(node.cond.trim());
    if (!guard || node.els.length > 0 || node.then.length === 0) return false;
    return node.then.every((stmt) => stmt.kind === 'stmt' && PROGRESS_WRITE.exec(stmt.text)?.[1] === guard[1]);
}

function branchMovesCleanly(nodes: readonly Tree[], index: Rs2Index): boolean {
    let moved = false;
    for (const node of nodes) {
        if (node.kind !== 'stmt') return false;
        if (CHANCE_MOVE.test(node.text)) {
            moved = true;
            continue;
        }
        if (CHANCE_PRESENTATION.test(node.text)) continue;
        const call = /^~(\.?[A-Za-z0-9_]+)\s*\(/.exec(node.text);
        if (moved && call && index.dialogue.get(call[1])?.kind === 'page') continue;
        return false;
    }
    return moved;
}

type ChanceState = { steps: Step[]; vars: Map<string, Value>; retry: ChanceRetry | null; moved: boolean };

/**
 * Unconditional same-click dialogue crossings guarded by a `stat_random` failure arm
 * that prints failure text and returns without moving (e.g. `touristtrap_minecart`).
 */
function analyzeChanceCrossing(index: Rs2Index, block: Rs2Block): Arm[] {
    let tree: Tree[];
    try {
        tree = parseTree(block.span.file, block.body);
    } catch {
        return [];
    }
    const finished: ChanceState[] = [];
    const step = (nodes: readonly Tree[], states: ChanceState[]): ChanceState[] => {
        let live = states;
        for (const node of nodes) {
            if (live.length === 0) return live;
            if (node.kind === 'while') return [];
            if (node.kind === 'if') {
                const concrete = live.map((state) => evalConcrete(node.cond, index, state.vars));
                if (concrete.every((value) => value !== null)) {
                    const yes = step(node.then, live.filter((_, at) => concrete[at] === true));
                    const no = step(node.els, live.filter((_, at) => concrete[at] === false));
                    live = [...yes, ...no];
                    continue;
                }
                const retry = extractChanceRetry(node, block);
                if (retry) {
                    if (live.some((state) => state.retry !== null)) return [];
                    live = live.map((state) => ({ ...state, retry }));
                    continue;
                }
                if (isHeldExclusion(node, index) || isProgressWrite(node)) continue;
                if (node.els.length > 0 && branchMovesCleanly(node.then, index) && branchMovesCleanly(node.els, index)) {
                    live = live.map((state) => ({ ...state, moved: true }));
                    continue;
                }
                return [];
            }
            if (node.kind === 'switch') {
                const next: ChanceState[] = [];
                for (const state of live) {
                    const value = intValue(node.subject, index.consts, state.vars);
                    if (value === undefined) return [];
                    const wanted = node.cases.find((entry) => entry.labels.some((label) => intValue(label, index.consts) === value))
                        ?? node.cases.find((entry) => entry.labels.includes('default'));
                    next.push(...(wanted ? step(wanted.body, [state]) : [state]));
                }
                live = next;
                continue;
            }
            const text = node.text;
            if (/^return\b/.test(text)) {
                finished.push(...live);
                return [];
            }
            if (CHANCE_MOVE.test(text)) {
                live = live.map((state) => ({ ...state, moved: true }));
                continue;
            }
            if (CHANCE_PRESENTATION.test(text)) continue;
            const choiceAssign = /^(?:def_[a-z]+\s+)?(\$[A-Za-z0-9_]+)\s*=\s*~(\.?[A-Za-z0-9_]+)\s*\((.*)\)$/s.exec(text);
            if (choiceAssign && index.dialogue.get(choiceAssign[2])?.kind === 'choice') {
                const spec = index.dialogue.get(choiceAssign[2])!;
                if (spec.kind !== 'choice') return [];
                const args = splitArgs(choiceAssign[3]);
                const next: ChanceState[] = [];
                for (const state of live) {
                    const options: string[] = [];
                    const values: number[] = [];
                    for (let at = 0; at < spec.options; at += 1) {
                        const opt = stringValue(args[2 * at] ?? '', state.vars);
                        const val = intValue(args[2 * at + 1] ?? '', index.consts, state.vars);
                        if (opt === null || val === undefined) return [];
                        options.push(pageLines(opt).join(' '));
                        values.push(val);
                    }
                    for (let pick = 0; pick < options.length; pick += 1) {
                        const vars = new Map(state.vars);
                        vars.set(choiceAssign[1], values[pick]);
                        next.push({
                            steps: [...state.steps, { kind: 'choice', options, pick, value: values[pick], source: here(block, node.line) }],
                            vars,
                            retry: state.retry,
                            moved: false,
                        });
                    }
                }
                live = next;
                continue;
            }
            const pageCall = /^~(\.?[A-Za-z0-9_]+)\s*\((.*)\)$/s.exec(text);
            if (pageCall && index.dialogue.get(pageCall[1])?.kind === 'page') {
                const spec = index.dialogue.get(pageCall[1])!;
                if (spec.kind !== 'page') return [];
                const args = splitArgs(pageCall[2]);
                const next: ChanceState[] = [];
                for (const state of live) {
                    if (state.moved) {
                        next.push(state);
                        continue;
                    }
                    const lineText = stringValue(args[spec.textArg] ?? '', state.vars);
                    if (lineText === null) return [];
                    next.push({
                        ...state,
                        steps: [...state.steps, { kind: 'page', page: { speaker: spec.speaker, lines: pageLines(lineText), source: here(block, node.line) } }],
                    });
                }
                live = next;
                continue;
            }
            return [];
        }
        return live;
    };
    const rest = step(tree, [{ steps: [], vars: new Map(), retry: null, moved: false }]);
    const answers: Answer[] = [];
    const seen = new Set<string>();
    for (const state of [...finished, ...rest]) {
        if (!state.moved || !state.retry || state.steps.length === 0) continue;
        const answer: Answer = { steps: state.steps, writes: [], when: [], unless: [], then: 'crosses', retry: state.retry };
        const key = JSON.stringify(answer);
        if (!seen.has(key)) {
            seen.add(key);
            answers.push(answer);
        }
    }
    if (answers.length === 0) return [];
    return [{ when: [], unless: [], arm: `${block.span.file}:${block.span.first}-${block.span.last}`, answers }];
}
/**
 * The dialogues `block` plays instead of its own work, one entry per arm (a distinct condition and place), with
 * every answer that ends in the crossing. Only an arm whose condition tests a variable is analysed (any other arm
 * plays every time); a path of such an arm that cannot be followed is an error with `file:line`.
 */
export function analyzeHandler(index: Rs2Index, block: Rs2Block): Arm[] {
    const paths = runHandler(index, block);
    const groups = new Map<string, Path[]>();
    for (const path of paths.filter((entry) => entry.first)) {
        const key = JSON.stringify([path.first?.requires, path.first?.arm]);
        groups.set(key, [...(groups.get(key) ?? []), path]);
    }
    const arms: Arm[] = [];
    for (const group of groups.values()) {
        const first = group[0].first!;
        const { when, unless } = split(first.requires);
        // Only a condition of the handler itself that tests a variable is an arm that can switch itself off; a
        // dialogue the handler plays unconditionally (or only inside a label) has no second click to derive.
        if (first.arm === '' || !when.some((atom) => atom.kind === 'varp')) continue;
        const broken = group.find((path) => path.poison);
        if (broken?.poison) throw new Error(`${broken.poison.source}: ${broken.poison.reason}`);
        const answers: Answer[] = [];
        const seen = new Set<string>();
        for (const path of group) {
            if (!path.moves && path.guarded) throw new Error(`${path.guarded.source}: ${path.guarded.reason}`);
            const then = path.moves ? 'crosses' : crossesNextClick(path, paths) ? 'click_again' : null;
            if (!then) continue;
            const answer: Answer = { steps: path.steps, writes: path.writes, ...split(path.requires.slice(first.requires.length)), then };
            const key = JSON.stringify(answer);
            if (!seen.has(key)) {
                seen.add(key);
                answers.push(answer);
            }
        }
        arms.push({ when, unless, arm: first.arm, answers });
    }
    if (arms.length === 0) arms.push(...analyzeChanceCrossing(index, block));
    return arms;
}
