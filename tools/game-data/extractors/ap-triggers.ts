import fs from 'node:fs';
import path from 'node:path';
import { walkContentFiles } from './common.ts';

/**
 * Approach-trigger facts of one loc or NPC config (`ap_triggers` on the Rust `LocNameRow` and
 * `NpcNameRow`). `ops`: operation texts whose slot has an `[ap…]` script and no `[op…]` script, so
 * the engine serves the click from the approach range. `ops_also_op`: slots that have both; the op
 * script serves the player standing at the target, the ap script serves it from range. `use_item`:
 * the item-on-target slot (`aplocu`, `apnpcu`), `only` or `also` with an operate script. `range`:
 * the smallest constant `p_aprange(n)` any of the config's ap scripts calls, the range at which the
 * script serves the click when the first run asks for a closer one by distance (`death_barman.rs2:1-4`;
 * a call under a `lineofsight` test is not a distance and is skipped); absent
 * when none does, which leaves the engine default of 10 (`PathingEntity.ts:67`).
 */
export type ApTriggers = { ops: string[]; ops_also_op?: string[]; use_item?: 'only' | 'also'; range?: number };

export type ApSubject = { name: string; category: string | null; opSlots: Map<number, string> };

export type TriggerFamily = 'loc' | 'npc';

/**
 * Trigger scripts by `[<ap|op><family><slot|u>,<subject>]` header, keyed `<ap|op><family><slot|u>`.
 * The subject is a config name or, with a leading underscore, a category
 * (`engine/src/engine/script/ScriptProvider.ts:124-134` looks the type up first, then the
 * category, then the global script).
 */
export type TriggerScripts = Map<string, Map<string, { range: number | null }>>;

export function parseTriggerHeaders(content: string, family: TriggerFamily): TriggerScripts {
    const triggers: TriggerScripts = new Map();
    const header = new RegExp(`^\\[(ap|op)${family}([1-5u]),([A-Za-z0-9_]+)\\]`);
    const aprange = /\bp_aprange\(\s*(\d+)\s*\)/;
    for (const file of walkContentFiles(path.join(content, 'scripts'), '.rs2')) {
        let current: { range: number | null } | null = null;
        let previous = '';
        for (const line of fs.readFileSync(file, 'utf8').split(/\r?\n/)) {
            const before = previous;
            if (line.trim() !== '') previous = line;
            if (line.startsWith('[')) {
                current = null;
                const match = header.exec(line);
                if (!match) continue;
                const key = `${match[1]}${family}${match[2]}`;
                let subjects = triggers.get(key);
                if (!subjects) triggers.set(key, (subjects = new Map()));
                subjects.set(match[3], (current = { range: null }));
                continue;
            }
            // A `p_aprange` under a `lineofsight` test asks for a closer range only when sight fails
            // (`wormbrain.rs2:15-18`); the bot clicks from a tile with sight, so it does not narrow the range.
            const call = current && !/lineofsight/.test(`${before} ${line}`) && aprange.exec(line);
            if (call && current) current.range = Math.min(current.range ?? Infinity, Number(call[1]));
        }
    }
    return triggers;
}

/**
 * The approach-trigger slots of one config. The engine runs the op trigger when it exists and the
 * player stands at the target (`Player.ts:1168-1183`), otherwise the ap trigger from anywhere
 * inside the approach range with line of sight (`Player.ts:1185-1217`, `PathingEntity.ts:422-436`).
 */
export function apTriggers(subject: ApSubject | undefined, family: TriggerFamily, triggers: TriggerScripts): ApTriggers | undefined {
    if (!subject) return undefined;
    const find = (key: string) => {
        const subjects = triggers.get(key);
        return subjects?.get(subject.name) ?? (subject.category !== null ? subjects?.get(`_${subject.category}`) : undefined);
    };
    const has = (key: string) => find(key) !== undefined;
    const ranges: number[] = [];
    const ops: string[] = [];
    const alsoOp: string[] = [];
    for (const [slot, text] of subject.opSlots) {
        const script = find(`ap${family}${slot}`);
        if (!script) continue;
        if (script.range !== null) ranges.push(script.range);
        (has(`op${family}${slot}`) ? alsoOp : ops).push(text);
    }
    const useScript = find(`ap${family}u`);
    if (useScript?.range != null) ranges.push(useScript.range);
    const use = useScript ? (has(`op${family}u`) ? 'also' : 'only') : undefined;
    if (ops.length === 0 && alsoOp.length === 0 && use === undefined) return undefined;
    return {
        ops,
        ...(alsoOp.length > 0 ? { ops_also_op: alsoOp } : {}),
        ...(use ? { use_item: use } : {}),
        ...(ranges.length > 0 ? { range: Math.min(...ranges) } : {}),
    };
}
