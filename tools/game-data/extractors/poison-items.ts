// The items whose use poisons an NPC, read from the parsed scripts and the decoded obj configs.
//
// The NPC poison timer lives in one content file: the procedure that damages an NPC names its countdown variable,
// and one procedure in that file stores a severity in that variable. Calls to that procedure are poison sites.
// In revisions with a separate npc_poison_start wrapper, follow it only when its single parameter is forwarded
// directly to the storing procedure. An item site's severity comes from `oc_param(<item>, <param>)` through one
// local variable; the facts are the objs whose `<param>` is above zero (including its default). Database-backed
// poison calls prove that items are not the only source, including calls inside an otherwise unmodeled statement.
// They disable the item-exclusive proof, rather than guessing their severity or lifetime.
// A forwarded procedure parameter has no item-source proof either; it also leaves item exclusivity false.
// An invalid item source, unparseable body, or non-unique poison timer/start is a file-and-line decode error.
//
// Every decode error names a content file and line, with one exception: when no script file mentions
// `^hitmark_poison` at all, there is no location to name, so the timer error says so (`no script mentions
// ^hitmark_poison`) and carries none. A file that mentions it anywhere (a procedure, another section kind such as
// `[label,...]`, or text before the first header) is always named, with the line of that section's first body line
// (or of the mention itself when no section holds it).
import fs from 'node:fs';
import path from 'node:path';
import { parseParamDefinitions, requireGatherText, walkContentFiles } from './common.ts';
import { packParameterIds, parameterValue, parseSections } from './combat.ts';
import type { ScriptSection } from './combat.ts';
import { stripComments } from './gathering-content.ts';
import { callArguments, loadRoutine, splitArguments, visitAll } from './shade-melee.ts';
import type { Routine } from './shade-melee.ts';

export type PoisonItemFacts = {
    /** Selected obj ids whose attacks can poison an NPC, ascending. */
    obj_ids: number[];
    /** Every poison call was proved to read an item parameter; required for equipment-based clearance. */
    item_exclusive: boolean;
};
type PoisonObject = { id: number; params?: ReadonlyMap<number, number | string> | null };
type SourceFile = { relative: string; text: string; sections: ScriptSection[] };

// Commands a severity expression may use around its one local variable.
const SEVERITY_COMMANDS = new Set(['add', 'sub', 'max', 'min']);

function sourceFiles(content: string): SourceFile[] {
    return walkContentFiles(path.join(content, 'scripts'), '.rs2').map((file) => {
        const text = stripComments(fs.readFileSync(file, 'utf8'));
        return { relative: path.relative(content, file).split(path.sep).join('/'), text, sections: parseSections(text) };
    });
}

const load = (section: ScriptSection, file: SourceFile) =>
    loadRoutine(`${section.kind},${section.target ?? ''}`, section.body, file.relative, section.bodyLine);

const squash = (text: string) => text.replace(/\s+/g, '');

function fail(file: string, line: number, message: string): never {
    throw new Error(`${file}:${line}: ${message}`);
}

/** A content location: the file and the 1-based line of a procedure or call site. */
type Place = { file: string; line: number };

const place = ({ file, line }: Place) => `${file}:${line}`;

/** The timer procedure of the NPC poison, its file and the variable that counts the poison down. */
function findTimer(files: SourceFile[]): { file: SourceFile; variable: string; line: number } {
    const found: { file: SourceFile; variable: string; line: number; target: string | null }[] = [];
    let mentioned: Place | undefined;
    for (const file of files) {
        const own = file.sections.find((section) => section.body.includes('hitmark_poison'));
        if (own) mentioned ??= { file: file.relative, line: own.bodyLine };
        else if (file.text.includes('hitmark_poison')) {
            mentioned ??= { file: file.relative, line: file.text.split(/\r?\n/).findIndex((line) => line.includes('hitmark_poison')) + 1 };
        }
        for (const section of file.sections) {
            if (section.kind !== 'proc' || !section.body.includes('hitmark_poison')) continue;
            const routine = load(section, file);
            let damages = false;
            const variables: string[] = [];
            visitAll(routine.nodes, ({ text, cond }) => {
                if (cond) return;
                if (squash(callArguments(text, 'npc_damage')?.[0] ?? '') === '^hitmark_poison') damages = true;
                const countdown = /^(%[A-Za-z0-9_]+)\s*=\s*sub\(\s*(%[A-Za-z0-9_]+)\s*,\s*1\s*\)$/.exec(text);
                if (countdown && countdown[1] === countdown[2]) variables.push(countdown[1]!);
            });
            if (!damages) continue;
            if (variables.length !== 1) {
                fail(file.relative, section.bodyLine, `poison timer ${section.target}: expected one countdown of the poison variable, found ${variables.length}`);
            }
            found.push({ file, variable: variables[0]!, line: section.bodyLine, target: section.target });
        }
    }
    if (found.length !== 1) {
        // The first timer found, else the first place that mentions the hitmark. The one error without a location
        // is the tree where no file mentions it at all (see the contract above).
        const where = found[0] ? { file: found[0].file.relative, line: found[0].line } : mentioned;
        const all = found.length > 1 ? ` (${found.map((entry) => `${entry.target} at ${place({ file: entry.file.relative, line: entry.line })}`).join(', ')})` : '';
        const message = `poison items: expected one procedure that deals ^hitmark_poison to an NPC, found ${found.length}${all}`;
        if (!where) throw new Error(`${message}; no script mentions ^hitmark_poison`);
        fail(where.file, where.line, message);
    }
    return found[0]!;
}

/** The procedure of the timer's file that stores its one parameter in the poison variable. */
function findStart(timer: { file: SourceFile; variable: string; line: number }): { name: string; line: number } {
    const starts: { name: string; line: number }[] = [];
    for (const section of timer.file.sections) {
        if (section.kind !== 'proc' || section.target === null) continue;
        const routine = load(section, timer.file);
        if (routine.params.length !== 1) continue;
        let stores = false;
        visitAll(routine.nodes, ({ text, cond }) => {
            if (!cond && new RegExp(`^${timer.variable}\\s*=\\s*\\${routine.params[0]}$`).test(text)) stores = true;
        });
        if (stores) starts.push({ name: section.target, line: section.bodyLine });
    }
    if (starts.length !== 1) {
        // No start procedure to name: the timer procedure that names the variable.
        const where = starts[0]?.line ?? timer.line;
        fail(timer.file.relative, where, `expected one procedure that stores its parameter in ${timer.variable}, found ${starts.length}`);
    }
    return starts[0]!;
}

/** The item-facing wrapper, when present, must forward its sole parameter directly to the storing procedure. */
function findStartNames(timer: { file: SourceFile }, start: { name: string }): string[] {
    if (start.name === 'npc_poison_start') return [start.name];
    const wrappers = timer.file.sections.filter((section) => section.kind === 'proc' && section.target === 'npc_poison_start');
    if (wrappers.length === 0) return [start.name];
    const wrapper = wrappers[0]!;
    if (wrappers.length !== 1) {
        fail(timer.file.relative, wrapper.bodyLine, `expected one npc_poison_start wrapper, found ${wrappers.length}`);
    }

    const routine = load(wrapper, timer.file);
    if (routine.params.length !== 1) {
        fail(timer.file.relative, wrapper.bodyLine, `npc_poison_start must take one severity forwarded to ${start.name}`);
    }
    const parameter = routine.params[0]!;
    const escapedStart = escapeRegExp(start.name);
    const mention = new RegExp(`(?<![A-Za-z0-9_$%^])~${escapedStart}(?![A-Za-z0-9_])`);
    const call = new RegExp(`^~${escapedStart}\\s*\\((.*)\\)$`);
    const reassignment = new RegExp(`^(?:def_int\\s+)?${escapeRegExp(parameter)}\\s*=`);
    let mentions = 0;
    let forwarded = 0;
    let reassigned = false;
    visitAll(routine.nodes, ({ text, cond }) => {
        if (reassignment.test(text)) reassigned = true;
        if (!mention.test(text)) return;
        mentions += text.match(new RegExp(mention, 'g'))?.length ?? 0;
        if (cond) return;
        const match = call.exec(text);
        if (!match) return;
        const args = splitArguments(match[1]!);
        if (args.length === 1 && squash(args[0]!) === squash(parameter)) forwarded++;
    });
    if (mentions !== 1 || forwarded !== 1 || reassigned) {
        fail(
            timer.file.relative,
            wrapper.bodyLine,
            `npc_poison_start must directly forward its unchanged severity to ${start.name}, found ${forwarded} valid calls from ${mentions} mentions`,
        );
    }
    return [start.name, wrapper.target!];
}

type Site = Place & { name: string };

/** Escapes a content procedure target for use in a regular expression. */
const escapeRegExp = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/**
 * Item parameters read by poison sites, and whether every site has an item-only proof.
 */
function siteParam(routine: Routine, section: ScriptSection, file: SourceFile, starts: readonly string[]): {
    params: Site[];
    itemExclusive: boolean;
} {
    const params: Site[] = [];
    let itemExclusive = true;
    const sources = starts.map((start) => ({
        start,
        call: new RegExp(`^~${escapeRegExp(start)}\\s*\\((.*)\\)$`),
        mention: new RegExp(`(?<![A-Za-z0-9_$%^])~${escapeRegExp(start)}(?![A-Za-z0-9_])`),
    }));
    visitAll(routine.nodes, ({ text, cond }) => {
        for (const { start, call, mention } of sources) {
            if (!mention.test(text)) continue;
            const where = section.bodyLine;
            if (cond) fail(file.relative, where, `${start} is called inside a condition`);
            const directArguments = callArguments(text, `~${start}`);
            if (directArguments?.length === 1
                && /^db_getfield\(\s*\$[A-Za-z0-9_]+\s*,\s*[A-Za-z0-9_]+:[A-Za-z0-9_]+\s*,\s*\d+\s*\)$/.test(directArguments[0]!)
                && text.match(new RegExp(mention, 'g'))?.length === 1) {
                itemExclusive = false;
                continue;
            }
            const match = call.exec(text);
            if (!match) fail(file.relative, where, `unsupported use of ${start}: ${text}`);
            const args = splitArguments(match[1]!);
            if (args.length !== 1) fail(file.relative, where, `${start} takes one severity, found ${args.length} arguments`);
            const argument = args[0]!;
            const locals = [...new Set(argument.match(/\$[A-Za-z0-9_]+/g) ?? [])];
            if (locals.length !== 1) fail(file.relative, where, `the severity ${argument} must read exactly one local variable`);
            const local = locals[0]!;
            const commands = [...argument.matchAll(/(?<![A-Za-z0-9_$%^~])([a-z_][a-z0-9_]*)\s*\(/g)].map((entry) => entry[1]!);
            const words = [...argument.replace(/\$[A-Za-z0-9_]+/g, '').matchAll(/[A-Za-z_][A-Za-z0-9_]*/g)].map((entry) => entry[0]!);
            if (!words.every((word) => SEVERITY_COMMANDS.has(word)) || !commands.every((word) => SEVERITY_COMMANDS.has(word))) {
                fail(file.relative, where, `the severity ${argument} uses a value other than ${local} and plain arithmetic`);
            }
            const definitions: string[] = [];
            let reassigned = false;
            visitAll(routine.nodes, ({ text: other, cond: isCond }) => {
                if (isCond) return;
                const definition = new RegExp(`^def_int\\s+\\${local}\\s*=\\s*(.+)$`).exec(other);
                if (definition) definitions.push(definition[1]!);
                else if (new RegExp(`^\\${local}\\s*=`).test(other)) reassigned = true;
            });
            if (definitions.length === 0 && !reassigned && routine.params.includes(local)) {
                itemExclusive = false;
                continue;
            }
            if (definitions.length !== 1 || reassigned) {
                fail(file.relative, where, `${local} must be defined once and never reassigned`);
            }
            const source = /^oc_param\((.+),\s*([A-Za-z0-9_]+)\s*\)$/.exec(definitions[0]!);
            if (!source) fail(file.relative, where, `${local} is not an item parameter read: ${definitions[0]}`);
            params.push({ name: source[2]!, file: file.relative, line: where });
        }
    });
    return { params, itemExclusive };
}

/**
 * Known objs whose attacks can poison an NPC: objs with a positive value of an item parameter read by a call to
 * the poison procedure or its structurally verified item-facing wrapper.
 */
export function extractPoisonItems(content: string, objects: readonly PoisonObject[]): PoisonItemFacts {
    const files = sourceFiles(content);
    const timer = findTimer(files);
    const start = findStart(timer);
    const starts = findStartNames(timer, start);
    const startPlace: Place = { file: timer.file.relative, line: start.line };
    const mention = new RegExp(`(?<![A-Za-z0-9_$%^])(?:${starts.map((name) => `~${escapeRegExp(name)}`).join('|')})(?![A-Za-z0-9_])`);
    // The first call site that reads each parameter: where a decode error about it is reported.
    const names = new Map<string, Site>();
    let sites = 0;
    let itemExclusive = true;
    for (const file of files) {
        if (file === timer.file) continue;
        for (const section of file.sections) {
            if (!mention.test(section.body)) continue;
            const result = siteParam(load(section, file), section, file, starts);
            if (result.params.length === 0 && result.itemExclusive) {
                fail(file.relative, section.bodyLine, `no call of ${starts.join(' or ')} found in ${section.kind},${section.target ?? ''}`);
            }
            sites += result.params.length + Number(!result.itemExclusive);
            itemExclusive &&= result.itemExclusive;
            for (const site of result.params) if (!names.has(site.name)) names.set(site.name, site);
        }
    }
    if (sites === 0) fail(startPlace.file, startPlace.line, `poison items: no script calls ${starts.join(' or ')}`);

    const ids = packParameterIds(content);
    const definitions = parseParamDefinitions(requireGatherText(content, 'scripts/skill_combat/configs/combat.param'));
    const poisonous = new Set<number>();
    for (const [name, site] of names) {
        if (!ids.has(name)) fail(site.file, site.line, `poison items: pack/param.pack is missing ${name}`);
        const definition = definitions.get(name);
        if (definition?.type?.toLowerCase() !== 'int') fail(site.file, site.line, `poison items: ${name} is not an integer parameter`);
        const fallback = definition.default === undefined ? Number.NaN : Number(definition.default);
        if (!Number.isSafeInteger(fallback)) fail(site.file, site.line, `poison items: ${name} has no valid content default`);
        for (const object of objects) {
            const raw = parameterValue(object.params, ids, name);
            const value = raw === undefined ? fallback : Number(raw);
            if (!Number.isSafeInteger(value)) fail(site.file, site.line, `poison items: obj ${object.id} has non-integer ${name} ${raw}`);
            if (value > 0) poisonous.add(object.id);
        }
    }
    if (poisonous.size === 0 && itemExclusive) {
        const first = names.values().next().value!;
        fail(first.file, first.line, `poison items: no obj has a positive ${[...names.keys()].join(', ')}`);
    }
    return { obj_ids: [...poisonous].sort((a, b) => a - b), item_exclusive: itemExclusive };
}

