import fs from 'node:fs';
import path from 'node:path';
import { worldFromMapsquare } from './common.ts';
import { parseRs2Blocks, parseSections, stripComments, walkContent } from './gathering-content.ts';

const SIGIL_SCRIPT = 'scripts/quests/quest_viking/scripts/viking_sigil.rs2';

type ScriptBlock = { header: string; body: string };
type ParsedCall = { start: number; end: number; args: string[] };

export type SeekDirection = { message: string; dx: number; dz: number };
export type DirectionSeekFacts = {
    held: string;
    op: string;
    npc: string;
    directions: SeekDirection[];
    found_message: string;
    spawn_centres: [number, number, number][];
    placement_radius: number;
    reveal_distance: number;
    lifetime_ticks: number;
};

function fail(label: string, reason: string): never {
    throw new Error(`${label}: ${reason}`);
}

function maskStrings(source: string) {
    const result = [...source];
    let quote: '"' | "'" | null = null;
    for (let index = 0; index < result.length; index++) {
        const character = source[index];
        if (quote === null) {
            if (character === '"' || character === "'") {
                quote = character;
                result[index] = ' ';
            }
            continue;
        }
        result[index] = character === '\n' || character === '\r' ? character : ' ';
        if (character === '\\' && index + 1 < result.length) {
            result[++index] = source[index] === '\n' || source[index] === '\r' ? source[index] : ' ';
        } else if (character === quote) {
            quote = null;
        }
    }
    return result.join('');
}

function scriptBlocks(source: string, label: string): ScriptBlock[] {
    const rows = parseRs2Blocks(label, stripComments(source)).map((block) => ({
        header: `${block.kind},${block.name}`,
        body: block.body.map((line) => line.text).join('\n'),
    }));
    if (rows.length === 0) fail(label, 'script has no section headers');
    return rows;
}

function oneBlock(blocks: readonly ScriptBlock[], header: string, label: string) {
    const matches = blocks.filter((block) => block.header === header);
    if (matches.length !== 1) fail(label, `expected one [${header}] section, found ${matches.length}`);
    return matches[0];
}

function balancedClose(source: string, openIndex: number, open: string, close: string, label: string) {
    if (source[openIndex] !== open) fail(label, `expected ${open}`);
    let depth = 0;
    let quote: '"' | "'" | null = null;
    for (let index = openIndex; index < source.length; index++) {
        const character = source[index];
        if (quote !== null) {
            if (character === '\\') index++;
            else if (character === quote) quote = null;
            continue;
        }
        if (character === '"' || character === "'") {
            quote = character;
        } else if (character === open) {
            depth++;
        } else if (character === close && --depth === 0) {
            return index;
        }
    }
    return fail(label, `unclosed ${open}`);
}

function splitArguments(source: string, label: string) {
    const args: string[] = [];
    let start = 0;
    const closing: string[] = [];
    let quote: '"' | "'" | null = null;
    for (let index = 0; index < source.length; index++) {
        const character = source[index];
        if (quote !== null) {
            if (character === '\\') index++;
            else if (character === quote) quote = null;
            continue;
        }
        if (character === '"' || character === "'") {
            quote = character;
        } else if (character === '(') {
            closing.push(')');
        } else if (character === '[') {
            closing.push(']');
        } else if (character === '{') {
            closing.push('}');
        } else if (closing.length > 0 && character === closing[closing.length - 1]) {
            closing.pop();
        } else if (closing.length === 0 && character === ',') {
            args.push(source.slice(start, index).trim());
            start = index + 1;
        }
    }
    if (quote !== null || closing.length > 0) fail(label, 'unbalanced call arguments');
    if (source.slice(start).trim() || args.length > 0) args.push(source.slice(start).trim());
    return args;
}

function calls(source: string, name: string, label: string): ParsedCall[] {
    const masked = maskStrings(source);
    const pattern = new RegExp(`\\b${name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\s*\\(`, 'g');
    const found: ParsedCall[] = [];
    for (const match of masked.matchAll(pattern)) {
        const start = match.index!;
        const openIndex = masked.indexOf('(', start);
        const closeIndex = balancedClose(source, openIndex, '(', ')', label);
        found.push({
            start,
            end: closeIndex + 1,
            args: splitArguments(source.slice(openIndex + 1, closeIndex), label),
        });
    }
    return found;
}

function callExpression(expression: string, name: string, label: string) {
    const trimmed = expression.trim();
    const found = calls(trimmed, name, label);
    if (found.length !== 1 || found[0].start !== 0 || found[0].end !== trimmed.length) {
        fail(label, `expected one ${name}(...) expression`);
    }
    return found[0].args;
}

function integerToken(value: string, min: number, max: number, label: string) {
    const token = value.trim();
    if (!/^\d+$/.test(token)) fail(label, `expected an unsigned integer, got ${token}`);
    const parsed = Number(token);
    if (!Number.isSafeInteger(parsed) || parsed < min || parsed > max) {
        fail(label, `integer ${token} is outside ${min}..=${max}`);
    }
    return parsed;
}

function configFields(content: string, extension: string, alias: string) {
    const matches = walkContent(content, 'scripts', [extension])
        .flatMap((file) => parseSections(file, fs.readFileSync(path.join(content, file), 'utf8')))
        .filter((section) => section.name === alias);
    if (matches.length !== 1) fail(extension, `expected one [${alias}] config, found ${matches.length}`);
    const label = matches[0].span.file;
    const fields = new Map<string, string>();
    for (const [key, values] of matches[0].props) {
        if (values.length !== 1) fail(label, `duplicate [${alias}] field ${key}`);
        fields.set(key, values[0]);
    }
    return fields;
}

function messageStatement(body: string, label: string) {
    const statements = [...body.matchAll(/\bmes\s*\(\s*("(?:\\.|[^"\\])*")\s*\)\s*;/g)];
    if (statements.length !== 1 || body.trim() !== statements[0][0].trim()) {
        fail(label, 'expected exactly one message statement in the selected branch');
    }
    try {
        const decoded: unknown = JSON.parse(statements[0][1]);
        if (typeof decoded !== 'string' || decoded.length === 0) fail(label, 'message is empty or not a string');
        return decoded;
    } catch (error) {
        if (error instanceof Error && error.message.startsWith(`${label}:`)) throw error;
        return fail(label, 'message string is not valid quoted text');
    }
}

function parseIfChain(source: string, start: number, label: string) {
    const branches: { condition: string; body: string }[] = [];
    let cursor = start;
    while (true) {
        cursor = skipWhitespace(source, cursor);
        const ifToken = /^if\b/.exec(source.slice(cursor));
        if (!ifToken) fail(label, 'expected an if/else-if direction chain');
        const conditionOpen = skipWhitespace(source, cursor + ifToken[0].length);
        const conditionClose = balancedClose(source, conditionOpen, '(', ')', label);
        const condition = source.slice(conditionOpen + 1, conditionClose);
        const bodyOpen = skipWhitespace(source, conditionClose + 1);
        const bodyClose = balancedClose(source, bodyOpen, '{', '}', label);
        branches.push({ condition, body: source.slice(bodyOpen + 1, bodyClose) });
        cursor = skipWhitespace(source, bodyClose + 1);
        const elseIf = /^else\s+if\b/.exec(source.slice(cursor));
        if (!elseIf) break;
        cursor += elseIf[0].lastIndexOf('if');
    }
    return { branches, end: cursor };
}

function skipWhitespace(source: string, from: number) {
    let cursor = from;
    while (cursor < source.length && /\s/.test(source[cursor])) cursor++;
    return cursor;
}

function directionConditions(condition: string, label: string) {
    const parts = condition.split('&');
    if (parts.length < 1 || parts.length > 2) fail(label, `unsupported direction condition ${condition.trim()}`);
    const signs = new Map<'x' | 'z', number>();
    for (const part of parts) {
        const match = /^\s*\$?delta_([xz])\s*(<|>)\s*0\s*$/.exec(part);
        if (!match) fail(label, `unsupported direction comparison ${part.trim()}`);
        const axis = match[1] as 'x' | 'z';
        if (signs.has(axis)) fail(label, `direction condition repeats delta_${axis}`);
        signs.set(axis, match[2] === '<' ? -1 : 1);
    }
    if (signs.size !== parts.length) fail(label, `unsupported direction condition ${condition.trim()}`);
    return { dx: signs.get('x') ?? 0, dz: signs.get('z') ?? 0, axes: signs.size };
}

function extractDirections(proc: string, label: string): SeekDirection[] {
    const masked = maskStrings(proc);
    const candidates: number[] = [];
    const ifPattern = /\bif\s*\(/g;
    for (const match of masked.matchAll(ifPattern)) {
        const openIndex = masked.indexOf('(', match.index!);
        const closeIndex = balancedClose(proc, openIndex, '(', ')', label);
        if (/\$?delta_[xz]\b/.test(proc.slice(openIndex + 1, closeIndex))) candidates.push(match.index!);
    }
    if (candidates.length === 0) fail(label, 'direction sign branches are missing');
    const chain = parseIfChain(proc, candidates[0], label);
    if (proc.slice(chain.end).trim()) fail(label, 'unexpected statements after the direction chain');
    if (chain.branches.length !== 8) fail(label, `expected eight direction branches, found ${chain.branches.length}`);

    let sawCardinal = false;
    const directions = chain.branches.map(({ condition, body }, index) => {
        const vector = directionConditions(condition, `${label} branch ${index + 1}`);
        if (vector.axes === 1) sawCardinal = true;
        else if (sawCardinal) fail(label, 'diagonal branches must precede cardinal else-if branches');
        if (vector.dx === 0 && vector.dz === 0) fail(label, 'direction branch has no signed axis');
        return {
            message: messageStatement(body, `${label} branch ${index + 1}`),
            dx: vector.dx,
            dz: vector.dz,
        };
    });
    const expected = new Set<number>();
    for (const dx of [-1, 0, 1]) {
        for (const dz of [-1, 0, 1]) {
            if (dx !== 0 || dz !== 0) expected.add(dx * 3 + dz);
        }
    }
    const actual = directions.map(({ dx, dz }) => dx * 3 + dz);
    if (new Set(actual).size !== actual.length || actual.some((vector) => !expected.has(vector))) {
        fail(label, 'direction branches do not cover each unique delta sign vector');
    }
    if (expected.size !== actual.length) fail(label, 'direction branches do not cover all eight delta sign vectors');
    return directions;
}

function parseNearBranch(proc: string, label: string) {
    const masked = maskStrings(proc);
    const matches = [...masked.matchAll(/\bif\s*\(\s*distance\s*\(\s*coord\s*,\s*npc_coord\s*\)\s*<\s*(\d+)\s*\)\s*\{/g)];
    if (matches.length !== 1) fail(label, `expected one strict distance-to-NPC reveal branch, found ${matches.length}`);
    const match = matches[0];
    const revealDistance = integerToken(match[1], 1, 65535, label);
    const openIndex = masked.indexOf('{', match.index!);
    const closeIndex = balancedClose(proc, openIndex, '{', '}', label);
    const body = proc.slice(openIndex + 1, closeIndex);
    const foundMessage = messageStatementFromBody(body, label);
    const adds = calls(body, 'npc_add', label);
    if (adds.length !== 1 || adds[0].args.length !== 3) fail(label, 'near branch must add exactly one NPC with a lifetime');
    const spawnCall = callExpression(adds[0].args[0], 'map_findsquare', label);
    if (spawnCall.length !== 4 || spawnCall[0] !== 'coord') fail(label, 'near branch NPC must use map_findsquare from coord');
    const npc = adds[0].args[1];
    if (!/^[A-Za-z0-9_]+$/.test(npc)) fail(label, `invalid near-branch NPC config ${npc}`);
    const lifetime = integerToken(adds[0].args[2], 1, 0xffff_ffff, label);
    return { foundMessage, npc, revealDistance, lifetime };
}

function messageStatementFromBody(body: string, label: string) {
    const statements = [...body.matchAll(/\bmes\s*\(\s*("(?:\\.|[^"\\])*")\s*\)\s*;/g)];
    if (statements.length !== 1) fail(label, `near branch must contain one appearance message, found ${statements.length}`);
    try {
        const decoded: unknown = JSON.parse(statements[0][1]);
        if (typeof decoded !== 'string' || decoded.length === 0) fail(label, 'appearance message is empty or not a string');
        return decoded;
    } catch (error) {
        if (error instanceof Error && error.message.startsWith(`${label}:`)) throw error;
        return fail(label, 'appearance message is not valid quoted text');
    }
}

function parseSpawnCases(body: string, count: number, label: string) {
    const centres: [number, number, number][] = [];
    let cursor = 0;
    while (skipWhitespace(body, cursor) < body.length) {
        cursor = skipWhitespace(body, cursor);
        const row = /^case\s+(\d+)\s*:\s*\$coord\s*=\s*(\d+(?:_\d+){4})\s*;/.exec(body.slice(cursor));
        if (!row) fail(label, `unsupported random spawn case near ${body.slice(cursor, cursor + 48).trim()}`);
        const caseIndex = integerToken(row[1], 0, count - 1, label);
        if (caseIndex !== centres.length) fail(label, `random spawn case ${caseIndex} is duplicated or out of order`);
        centres.push(parseCoordinate(row[2], label));
        cursor += row[0].length;
    }
    if (centres.length !== count) fail(label, `random(${count}) has ${centres.length} spawn cases`);
    return centres;
}

function parseCoordinate(value: string, label: string): [number, number, number] {
    if (!/^\d+(?:_\d+){4}$/.test(value)) fail(label, `unsupported coordinate literal ${value}`);
    const parts = value.split('_').map((part) => Number(part));
    if (parts.some((part) => !Number.isSafeInteger(part))) fail(label, `invalid coordinate literal ${value}`);
    const [plane, mx, mz, lx, lz] = parts;
    if (plane > 3 || lx > 63 || lz > 63) fail(label, `coordinate literal is outside world tile bounds ${value}`);
    const tile = worldFromMapsquare(mx, mz, lx, lz, plane);
    if ([tile.x, tile.z, tile.plane].some((part) => !Number.isSafeInteger(part) || part < -0x8000_0000 || part > 0x7fff_ffff)) {
        fail(label, `coordinate literal exceeds i32 range ${value}`);
    }
    return [tile.x, tile.z, tile.plane];
}

function parseSpawn(proc: string, label: string) {
    const switches = calls(proc, 'switch_int', label);
    if (switches.length !== 1 || switches[0].args.length !== 1) fail(label, 'expected one switch_int(random(count))');
    const randomArgs = callExpression(switches[0].args[0], 'random', label);
    if (randomArgs.length !== 1) fail(label, 'random spawn switch must have one bound');
    const count = integerToken(randomArgs[0], 1, 65535, label);
    const bodyOpen = skipWhitespace(proc, switches[0].end);
    const bodyClose = balancedClose(proc, bodyOpen, '{', '}', label);
    const centres = parseSpawnCases(proc.slice(bodyOpen + 1, bodyClose), count, label);

    const adds = calls(proc, 'npc_add', label);
    if (adds.length !== 1 || adds[0].args.length !== 3) fail(label, 'spawn procedure must add one NPC with a lifetime');
    const placement = callExpression(adds[0].args[0], 'map_findsquare', label);
    if (placement.length !== 4 || placement[0] !== '$coord') fail(label, 'spawn NPC must use map_findsquare from the selected coord');
    integerToken(placement[1], 0, 65535, label);
    const radius = integerToken(placement[2], 1, 65535, label);
    return { centres, radius };
}

function heldOperation(blocks: readonly ScriptBlock[], label: string) {
    const handlers = blocks.flatMap((block) => {
        const match = /^opheld([1-5]),([A-Za-z0-9_]+)$/.exec(block.header);
        if (!match || !/~\s*draugen_locate\s*;/.test(maskStrings(block.body))) return [];
        return [{ operation: Number(match[1]), held: match[2] }];
    });
    if (handlers.length !== 1) fail(label, `expected one held-item handler that calls draugen_locate, found ${handlers.length}`);
    return handlers[0];
}

export function extractDirectionSeek(content: string): DirectionSeekFacts | undefined {
    const scriptPath = path.join(content, SIGIL_SCRIPT);
    if (!fs.existsSync(scriptPath)) return undefined;
    const label = SIGIL_SCRIPT;
    const blocks = scriptBlocks(fs.readFileSync(scriptPath, 'utf8'), label);
    const held = heldOperation(blocks, label);
    const locate = oneBlock(blocks, 'proc,draugen_locate', label);
    const near = parseNearBranch(locate.body, `${label} [proc,draugen_locate]`);
    const directions = extractDirections(locate.body, `${label} [proc,draugen_locate] directions`);
    const spawn = oneBlock(blocks, 'proc,spawn_draugen_butterfly', label);
    const spawnFacts = parseSpawn(spawn.body, `${label} [proc,spawn_draugen_butterfly]`);

    const itemFields = configFields(content, '.obj', held.held);
    const op = itemFields.get(`iop${held.operation}`)?.trim();
    if (!op) fail(label, `[${held.held}] has no iop${held.operation} label`);
    configFields(content, '.npc', near.npc);

    return {
        held: held.held,
        op,
        npc: near.npc,
        directions,
        found_message: near.foundMessage,
        spawn_centres: spawnFacts.centres,
        placement_radius: spawnFacts.radius,
        reveal_distance: near.revealDistance,
        lifetime_ticks: near.lifetime,
    };
}
