// Structural reader for a melee attack that a content handler builds from the shared combat routines instead
// of calling `npc_meleeattack` (Mort'ton's shades, `game_mortton/scripts/mortton_shades.rs2`).
//
// It derives facts from the parsed bodies: which routines the handler reaches, the roll that decides a hit,
// every assignment to the damage value, where the combat variables are recorded, and which type the NPC
// changes into. Whitespace, comments and line breaks never matter. A body it cannot parse is a decode error
// with file and line. A body that parses but builds an attack outside the modeled vocabulary is reported as
// `null`, so the caller keeps that NPC's attack bespoke (unknown), never promoting it.
import { parseBody, returns } from './gathering-rs2.ts';
import type { Node } from './gathering-rs2.ts';
import type { CombatScript, CombatScripts, ScriptSection } from './combat.ts';

/** The type an NPC changes into when its handler runs. */
export type WakeTarget = { kind: 'param'; name: string } | { kind: 'config'; name: string };
export type CustomMeleeFacts = {
    /** `null`: the attack runs in place. */
    wakes: WakeTarget | null;
    /** The combat variables are recorded on a hit only (a miss leaves the player's last combat unchanged). */
    varsOnHitOnly: boolean;
};

export type Routine = { name: string; file: string; params: string[]; nodes: Node[] };
export type Visit = { text: string; path: { cond: string; polarity: boolean; loop: boolean }[]; cond: boolean };

// Shared routines that the risk model already assumes: the single-way check, the roll, the maximum hit, the
// protection check and the combat variables. They are not read again here.
const SHARED_PROCEDURES = new Set([
    'npc_check_notcombat',
    'npc_check_notcombat_self',
    'npc_melee_attack_roll',
    'npc_melee_maxhit',
    'player_defence_roll_specific',
    'check_protect_prayer',
    'npc_set_attack_vars',
]);
// Player queues of the shared melee attack: the damage itself and the retaliation.
const SHARED_QUEUES = new Set(['combat_damage_player', 'playerhit_n_retaliate']);
// Commands that cannot hurt the player's hitpoints, poison the player or move the player. `stat_sub` is checked
// for its skill, the queue commands for their label, `npc_changetype` for its place.
const INERT_COMMANDS = new Set([
    'add',
    'anim',
    'clearbit',
    'clearqueue',
    'if_close',
    'longqueue',
    'mes',
    'npc_anim',
    'npc_changetype',
    'npc_findall',
    'npc_findnext',
    'npc_getmode',
    'npc_param',
    'npc_queue',
    'npc_setmode',
    'npc_stat',
    'npc_statheal',
    'queue',
    'random',
    'randominc',
    'return',
    'setbit',
    'sound_synth',
    'spotanim_pl',
    'stat_sub',
    'testbit',
]);
const SCHEDULERS = new Set(['queue', 'longqueue', 'clearqueue']);
const MAX_DEPTH = 8;

const squash = (text: string) => text.replace(/\s+/g, '');

function decodeError(file: string, line: number, message: string) {
    return new Error(`${file}:${line}: ${message}`);
}

export function loadRoutine(name: string, body: string, file: string, bodyLine: number): Routine {
    const lines = body.split('\n').map((text, index) => ({ line: bodyLine + index, text }));
    let params: string[] = [];
    const first = lines[0];
    if (first && first.text.trim().startsWith('(')) {
        // The header's parameter and return lists open the body: `(int $damage, int $delay)(int)`.
        const signature = /^\s*\(([^()]*)\)\s*(?:\(([^()]*)\))?/.exec(first.text);
        if (signature) {
            params = signature[1]!.split(',').flatMap((part) => /\$[A-Za-z0-9_]+/.exec(part)?.slice(0, 1) ?? []);
            first.text = first.text.slice(signature[0].length);
        }
    }
    try {
        return { name, file, params, nodes: parseBody(lines) };
    } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        const line = Number(/line (\d+)/.exec(message)?.[1] ?? bodyLine);
        throw decodeError(file, line, `cannot decode ${name}: ${message}`);
    }
}

export function visitAll(nodes: Node[], visit: (item: Visit) => void, path: Visit['path'] = []) {
    for (const node of nodes) {
        if (node.kind === 'stmt') {
            visit({ text: node.text, path, cond: false });
        } else if (node.kind === 'while') {
            visit({ text: node.cond, path, cond: true });
            visitAll(node.body, visit, [...path, { cond: squash(node.cond), polarity: true, loop: true }]);
        } else {
            visit({ text: node.cond, path, cond: true });
            visitAll(node.then, visit, [...path, { cond: squash(node.cond), polarity: true, loop: false }]);
            visitAll(node.els, visit, [...path, { cond: squash(node.cond), polarity: false, loop: false }]);
        }
    }
}

function scan(text: string) {
    const clean = text.replace(/"(?:[^"\\]|\\.)*"/g, '""');
    const procedures = [...clean.matchAll(/~([A-Za-z_][A-Za-z0-9_]*)/g)].map((match) => match[1]!);
    const commands = [...clean.matchAll(/(?<![A-Za-z0-9_$%^~])\.?([a-z_][a-z0-9_]*)\*?\s*\(/g)].map((match) => ({
        name: match[1]!,
        firstArgument: /^\s*(-?[A-Za-z0-9_]+)/.exec(clean.slice(match.index! + match[0].length))?.[1] ?? '',
    }));
    return { procedures, commands };
}

export function splitArguments(text: string): string[] {
    const args: string[] = [];
    let depth = 0;
    let start = 0;
    for (let index = 0; index < text.length; index++) {
        const character = text[index];
        if (character === '(') depth++;
        else if (character === ')') depth--;
        else if (character === ',' && depth === 0) {
            args.push(text.slice(start, index).trim());
            start = index + 1;
        }
    }
    args.push(text.slice(start).trim());
    return args;
}

export function callArguments(text: string, name: string): string[] | null {
    const at = new RegExp(`(?<![A-Za-z0-9_$%^~])${name}\\*?\\s*\\(`).exec(text);
    if (!at) return null;
    let depth = 0;
    for (let index = at.index + at[0].length - 1; index < text.length; index++) {
        if (text[index] === '(') depth++;
        else if (text[index] === ')' && --depth === 0) {
            return splitArguments(text.slice(at.index + at[0].length, index));
        }
    }
    return null;
}

/** The routines of one handler: the handler itself, then every procedure and queue it reaches. */
function reachableRoutines(
    handler: Routine,
    script: CombatScript,
    scripts: CombatScripts,
): { routines: Routine[]; sharedOnly: boolean } | null {
    const routines = [handler];
    const seen = new Set<string>();
    const open = (routine: Routine, depth: number): boolean => {
        if (depth > MAX_DEPTH) return false;
        const referenced: { name: string; queue: boolean }[] = [];
        visitAll(routine.nodes, ({ text }) => {
            const found = scan(text);
            for (const name of found.procedures) referenced.push({ name, queue: false });
            for (const command of found.commands) {
                if (SCHEDULERS.has(command.name) && command.firstArgument !== '') {
                    referenced.push({ name: command.firstArgument, queue: true });
                }
            }
        });
        for (const { name, queue } of referenced) {
            if (queue ? SHARED_QUEUES.has(name) : SHARED_PROCEDURES.has(name)) continue;
            const key = `${queue ? 'queue' : 'proc'}:${name}`;
            if (seen.has(key)) continue;
            seen.add(key);
            const candidates = queue
                ? scripts.queues.get(name) ?? []
                : script.procedures.get(name) ?? scripts.procedures.get(name) ?? [];
            if (candidates.length !== 1) return false;
            const next = loadRoutine(name, candidates[0]!.body, candidates[0]!.file, candidates[0]!.bodyLine);
            routines.push(next);
            if (!open(next, depth + 1)) return false;
        }
        return true;
    };
    return open(handler, 0) ? { routines, sharedOnly: true } : null;
}

function vocabularyIsModeled(routines: Routine[]) {
    let modeled = true;
    for (const routine of routines) {
        visitAll(routine.nodes, ({ text }) => {
            for (const command of scan(text).commands) {
                if (!INERT_COMMANDS.has(command.name)) modeled = false;
                // A drain of the hitpoints is damage.
                if (command.name === 'stat_sub' && command.firstArgument === 'hitpoints') modeled = false;
                if (command.name === 'queue' && !SHARED_QUEUES.has(command.firstArgument)) modeled = false;
            }
        });
    }
    return modeled;
}

const topStatements = (routine: Routine) =>
    routine.nodes.flatMap((node, index) => (node.kind === 'stmt' ? [{ text: node.text, index }] : []));

type RollShape = { damage: string; hit: string | null; sink: string; arguments: string[]; at: number };

/** The shared roll: `def_int $a = ~npc_melee_attack_roll` ... `if (randominc($a) > randominc($d)) { $x = randominc($m); $h = true; }` and the sink call. */
function rollShape(routine: Routine): RollShape | null {
    const statements = topStatements(routine);
    const define = (pattern: RegExp) => {
        const found = statements.map((statement) => pattern.exec(statement.text)).filter((match) => match !== null);
        return found.length === 1 ? found[0]![1]! : null;
    };
    const attack = define(/^def_int (\$[A-Za-z0-9_]+) = ~npc_melee_attack_roll(?:\(\))?$/);
    const defence = define(/^def_int (\$[A-Za-z0-9_]+) = ~player_defence_roll_specific\(npc_param\(damagetype\)\)$/);
    const maximum = define(/^def_int (\$[A-Za-z0-9_]+) = ~npc_melee_maxhit(?:\(\))?$/);
    if (attack === null || defence === null || maximum === null) return null;
    const rolls = routine.nodes.flatMap((node, index) =>
        node.kind === 'if' && squash(node.cond) === `randominc(${attack})>randominc(${defence})` ? [{ node, index }] : []);
    if (rolls.length !== 1) return null;
    const { node, index } = rolls[0]!;
    if (node.els.length !== 0 || node.then.some((child) => child.kind !== 'stmt')) return null;
    let damage: string | null = null;
    let hit: string | null = null;
    for (const child of node.then) {
        if (child.kind !== 'stmt') return null;
        const assignment = /^(\$[A-Za-z0-9_]+)\s*=\s*(.+)$/.exec(child.text);
        if (!assignment) return null;
        const value = squash(assignment[2]!);
        if (value === `randominc(${maximum})` && damage === null) damage = assignment[1]!;
        else if (value === 'true' && hit === null) hit = assignment[1]!;
        else return null;
    }
    if (damage === null) return null;
    const initial = (name: string, pattern: string) =>
        statements.filter((statement) => statement.index < index && squash(statement.text) === squash(pattern)).length === 1;
    if (!initial(damage, `def_int ${damage} = 0`)) return null;
    if (hit !== null && !initial(hit, `def_boolean ${hit} = false`)) return null;
    // Nothing else in the routine: the definitions, the roll and the call that hands the result on.
    const rest = routine.nodes.filter((node, position) => position !== index && !(node.kind === 'stmt'
        && /^(?:def_int|def_boolean) \$[A-Za-z0-9_]+ = /.test(node.text)));
    if (rest.length !== 1 || rest[0]!.kind !== 'stmt') return null;
    const sink = /^~([A-Za-z_][A-Za-z0-9_]*)\s*\((.*)\)$/.exec(rest[0]!.text);
    if (!sink) return null;
    const args = splitArguments(sink[2]!);
    if (args.filter((arg) => arg === damage).length !== 1) return null;
    if (hit !== null && args.filter((arg) => arg === hit).length !== 1) return null;
    return { damage, hit, sink: sink[1]!, arguments: args, at: routine.nodes.indexOf(rest[0]!) };
}

/** True when the routine refuses the attack, before position `at`, whenever `condition` holds. */
function refusesBefore(routine: Routine, condition: string, at: number) {
    return routine.nodes.some((node, index) =>
        index < at && node.kind === 'if' && squash(node.cond) === squash(condition) && node.els.length === 0 && returns(node.then));
}

function wakeTarget(handler: Routine): WakeTarget | null | 'unsupported' {
    let target: WakeTarget | null = null;
    let unsupported = false;
    visitAll(handler.nodes, ({ text, cond }) => {
        if (cond) return;
        const args = callArguments(text, 'npc_changetype');
        if (args === null) return;
        const first = args[0] ?? '';
        const param = /^npc_param\(\s*([A-Za-z0-9_]+)\s*\)$/.exec(first);
        const literal = /^[A-Za-z][A-Za-z0-9_]*$/.test(first) && first !== 'null' ? first : null;
        const next: WakeTarget | null = args.length !== 2
            ? null
            : param ? { kind: 'param', name: param[1]! } : literal ? { kind: 'config', name: literal } : null;
        if (next === null || (target !== null && (target.kind !== next.kind || target.name !== next.name))) unsupported = true;
        else target = next;
    });
    return unsupported ? 'unsupported' : target;
}

/**
 * Derive the attack of an `ai_opplayer2` handler that rolls the shared melee attack through its own routines.
 * Returns `null` when the attack is not exactly that (so it stays bespoke), and throws a decode error with the
 * file and line when a body cannot be parsed.
 */
export function extractCustomMelee(
    section: ScriptSection,
    script: CombatScript,
    scripts: CombatScripts,
): CustomMeleeFacts | null {
    const handler = loadRoutine(`handler ${section.kind},${section.target ?? ''}`, section.body, script.relative, section.bodyLine);
    const reached = reachableRoutines(handler, script, scripts);
    if (reached === null) return null;
    const { routines } = reached;
    if (!vocabularyIsModeled(routines)) return null;

    // The roll, and the one routine that calls it.
    const rolls = routines.flatMap((routine) => {
        const shape = rollShape(routine);
        return shape === null ? [] : [{ routine, shape }];
    });
    if (rolls.length !== 1) return null;
    const { routine: roller, shape } = rolls[0]!;
    const entries = routines.flatMap((routine) => {
        const call = new RegExp(`^~${roller.name}(?:\\s*\\(\\s*\\))?$`);
        const index = routine.nodes.findIndex((node) => node.kind === 'stmt' && call.test(node.text));
        return index < 0 ? [] : [{ routine, index }];
    });
    if (entries.length !== 1) return null;
    const entry = entries[0]!;
    // Single-way combat: the attack starts only after both shared checks accepted it.
    if (!refusesBefore(entry.routine, '~npc_check_notcombat = false', entry.index)
        || !refusesBefore(entry.routine, '~npc_check_notcombat_self = false', entry.index)) {
        return null;
    }

    // The sink records the combat variables and queues the damage.
    const sink = routines.find((routine) => routine.name === shape.sink);
    if (sink === undefined || sink.params.length !== shape.arguments.length) return null;
    const damageParam = sink.params[shape.arguments.indexOf(shape.damage)]!;
    const hitParam = shape.hit === null ? null : sink.params[shape.arguments.indexOf(shape.hit)]!;

    let queued = 0;
    let damageIsBounded = true;
    const recorded: Visit['path'][] = [];
    let anywhereElse = false;
    let transformIsGuarded = true;
    for (const routine of routines) {
        visitAll(routine.nodes, ({ text, path }) => {
            const damageQueue = callArguments(text, 'queue');
            if (damageQueue?.[0] === 'combat_damage_player') {
                queued += 1;
                if (routine !== sink || path.some((step) => step.loop) || squash(text) !== `queue(combat_damage_player,0,${damageParam})`) {
                    damageIsBounded = false;
                }
            }
            if (/(?<![A-Za-z0-9_$%^])~npc_set_attack_vars\b/.test(text)) {
                if (routine === sink) recorded.push(path);
                else anywhereElse = true;
            }
            if (routine !== routines[0] && callArguments(text, 'npc_changetype') !== null
                && !path.some((step) => step.polarity && step.cond === squash('~npc_check_notcombat = false'))) {
                transformIsGuarded = false;
            }
            if (routine === sink) {
                const assignment = new RegExp(`^\\${damageParam}\\s*=\\s*(.+)$`).exec(text);
                if (assignment && squash(assignment[1]!) !== '0') damageIsBounded = false;
            }
        });
    }
    if (queued !== 1 || !damageIsBounded || anywhereElse || recorded.length !== 1 || !transformIsGuarded) return null;
    const path = recorded[0]!;
    let varsOnHitOnly: boolean;
    if (path.length === 0) {
        varsOnHitOnly = false;
    } else if (hitParam !== null && path.length === 1 && path[0]!.polarity
        && path[0]!.cond === squash(`${hitParam} = true`) && !path[0]!.loop) {
        varsOnHitOnly = true;
    } else {
        return null;
    }

    const wakes = wakeTarget(handler);
    if (wakes === 'unsupported') return null;
    return { wakes, varsOnHitOnly };
}
