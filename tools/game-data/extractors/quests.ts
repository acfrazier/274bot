// M-296 owns full-roster extraction/resolution programs; this preserves the existing query asset.
import fs from 'node:fs';
import path from 'node:path';
import { integer, parsePack, requireGatherText, walkContentFiles } from './common.ts';
import { parseRs2Blocks, stripComment, stripComments, walkContent, type Rs2Block } from './gathering-content.ts';
import { parseBody, walkStatements, type Node, type Stmt } from './gathering-rs2.ts';
import {
    createIncrementBoundResolver,
    createPostCompletionWriterFinder,
    parseProgressStatements,
    questCompletionPrerequisites,
    type IncrementBoundResolver,
    type PostCompletionWriterFinder,
} from './prereq-preservation.ts';
import { proveJournalStageKey, switchIntAsIf, type JournalStageKeyProof } from './prereq-journal-proof.ts';
const QUEST_IDENTITY_SEEDS = [
    { id: 'cook', component: 'cook' },
    { id: 'runemysteries', component: 'runemysteries' },
    { id: 'murder', component: 'murder' },
    { id: 'waterfall', component: 'waterfall' },
    { id: 'death', component: 'death' },
    { id: 'zanaris', component: 'zanaris' },
] as const;

/** Source files scanned when quest progress domains are derived. */
export function questIdentityAnalysisFiles(content: string) {
    return walkContent(content, 'scripts', ['.rs2', '.constant', '.varp']).filter(productionScriptPath);
}
function productionScriptPath(file: string) {
    return !file.split(/[\\/]/).some((segment) => segment === '_test' || segment === 'debug');
}

type QuestItemAlias = { alias: string; quantity: number | null; kind: 'inv' | 'use-site' };
type QuestSkillGate = { skill: string; level: number };
type QuestRequirements = {
    qualification: 'partial';
    skills: QuestSkillGate[];
    items: QuestItemAlias[];
    empty_must_have: boolean;
    unknown_as_satisfied: false;
};

type QuestIdentityOutputRow = {
    id: string;
    component: string;
    display: string;
    varp: string;
    varp_id: number;
    complete: number;
    quest_points: number;
    completion_range_after_login: { min: number; max: number } | null;
    unknown_sides: string[];
    requirements: QuestRequirements;
    members: boolean;
    kind: 'quest' | 'stub' | 'miniquest';
    journal_title: string | null;
    journal_script: string | null;
};

function parseQuestColourCalls(text: string) {
    const calls: { component: string; progress: string; complete: string }[] = [];
    for (const raw of text.split(/\r?\n/)) {
        const line = raw.trim();
        if (!line.startsWith('~send_quest_progress_colour(questlist:')) continue;
        const match = /^~send_quest_progress_colour\(questlist:([A-Za-z0-9_]+),\s*([^,]+),\s*(.+)\);$/.exec(line);
        if (!match) throw new Error(`quests.rs2: malformed colour call ${line}`);
        calls.push({ component: match[1], progress: match[2].trim(), complete: match[3].trim() });
    }
    return calls;
}

function parseQuestConstants(text: string, label = 'quest.constant', allowEmpty = false) {
    const out = new Map<string, number>();
    for (const raw of text.split(/\r?\n/)) {
        const line = raw.trim();
        if (!line || line.startsWith('//')) continue;
        const match = /^\^([A-Za-z0-9_]+)\s*=\s*(-?\d+)\s*(?:\/\/.*)?$/.exec(line);
        if (!match) continue;
        if (out.has(match[1])) throw new Error(`${label}: duplicate ^${match[1]}`);
        out.set(match[1], integer(match[2], `^${match[1]}`));
    }
    if (out.size === 0 && !allowEmpty) throw new Error(`${label}: no constants`);
    return out;
}
function questConstantsFor377(content: string, base: ReadonlyMap<string, number>) {
    const values = new Map(base);
    const ambiguous = new Set<string>();
    const root = path.join(content, 'scripts/quests');
    const files = walkContentFiles(root, '.constant')
        .filter((file) => !file.includes('/_test/') && !file.includes('/_unpack/'));
    for (const file of files) {
        const label = path.relative(content, file).split(path.sep).join('/');
        const local = parseQuestConstants(fs.readFileSync(file, 'utf8'), label, true);
        for (const [name, value] of local) {
            if (ambiguous.has(name)) continue;
            const previous = values.get(name);
            if (previous !== undefined && previous !== value) {
                values.delete(name);
                ambiguous.add(name);
            } else {
                values.set(name, value);
            }
        }
    }
    return { values, ambiguous };
}


function parseQuestListText(text: string) {
    const out = new Map<string, string>();
    let section: string | null = null;
    for (const raw of text.split(/\r?\n/)) {
        const line = raw.trim();
        if (!line || line.startsWith('//')) continue;
        if (line.startsWith('[') && line.endsWith(']')) {
            section = line.slice(1, -1);
            continue;
        }
        if (!section || !line.startsWith('text=')) continue;
        if (out.has(section)) throw new Error(`questlist.if: duplicate text= for ${section}`);
        const display = line.slice('text='.length).trim();
        if (!display) throw new Error(`questlist.if: empty text= for ${section}`);
        out.set(section, display);
    }
    return out;
}

function scriptHas(text: string, pattern: RegExp, label: string) {
    if (!pattern.test(text)) throw new Error(label);
}

function cookRequirements(text: string): QuestRequirements {
    const aliases = ['egg', 'bucket_milk', 'pot_flour'] as const;
    for (const alias of aliases) {
        scriptHas(text, new RegExp(`inv_total\\(inv, ${alias}\\)(?![A-Za-z0-9_])`), `quest_cook.rs2: missing inv_total for ${alias}`);
        scriptHas(text, new RegExp(`inv_del\\(inv, ${alias}, 1\\)(?![A-Za-z0-9_])`), `quest_cook.rs2: missing inv_del quantity 1 for ${alias}`);
    }
    return {
        qualification: 'partial',
        skills: [],
        items: aliases.map((alias) => ({ alias, quantity: 1, kind: 'inv' as const })),
        empty_must_have: false,
        unknown_as_satisfied: false,
    };
}

function waterfallRequirements(text: string): QuestRequirements {
    scriptHas(text, /last_useitem ! rope(?![A-Za-z0-9_])/, 'quest_waterfall.rs2: missing rope use-site check');
    return {
        qualification: 'partial',
        skills: [],
        items: [{ alias: 'rope', quantity: null, kind: 'use-site' }],
        empty_must_have: false,
        unknown_as_satisfied: false,
    };
}

function zanarisRequirements(text: string): QuestRequirements {
    const skills = [
        { skill: 'woodcutting', level: 36 },
        { skill: 'crafting', level: 31 },
    ];
    for (const gate of skills) {
        scriptHas(text, new RegExp(`stat\\(${gate.skill}\\) < ${gate.level}(?!\\d)`), `quest_zanaris.rs2: missing ${gate.skill} gate ${gate.level}`);
    }
    return {
        qualification: 'partial',
        skills,
        items: [],
        empty_must_have: false,
        unknown_as_satisfied: false,
    };
}

function emptyMustHave(): QuestRequirements {
    return {
        qualification: 'partial',
        skills: [],
        items: [],
        empty_must_have: true,
        unknown_as_satisfied: false,
    };
}

function requirementsFor(id: string, content: string): QuestRequirements {
    if (id === 'cook') return cookRequirements(requireGatherText(content, 'scripts/quests/quest_cook/scripts/quest_cook.rs2'));
    if (id === 'waterfall') return waterfallRequirements(requireGatherText(content, 'scripts/quests/quest_waterfall/scripts/quest_waterfall.rs2'));
    if (id === 'zanaris') return zanarisRequirements(requireGatherText(content, 'scripts/quests/quest_zanaris/scripts/quest_zanaris.rs2'));
    return emptyMustHave();
}

function parseQuestListEntries(text: string) {
    const entries: { component: string; display: string; members: boolean; stub: boolean }[] = [];
    let section: string | null = null;
    let members = false;
    for (const raw of text.split(/\r?\n/)) {
        const line = raw.trim();
        if (!line || line.startsWith('//')) continue;
        if (line.startsWith('[') && line.endsWith(']')) {
            section = line.slice(1, -1);
            continue;
        }
        if (!section || !line.startsWith('text=')) continue;
        const display = line.slice('text='.length).trim();
        if (!display) throw new Error(`questlist.if: empty text= for ${section}`);
        if (display === 'FREE QUESTS:') {
            members = false;
            continue;
        }
        if (display === 'MEMBERS QUESTS:') {
            members = true;
            continue;
        }
        if (display === 'Quest Journal') continue;
        if (section.startsWith('com_') && display === 'Haunted Mine') {
            entries.push({ component: 'hauntedmine', display, members, stub: true });
            continue;
        }
        if (section.startsWith('com_')) continue;
        entries.push({ component: section, display, members, stub: false });
    }
    return entries;
}

function journalTitle(block: Rs2Block): string | null {
    const text = block.body.map(({ text }) => stripComment(text)).join('\n');
    const literal = /~quest_journal\(\s*"([^"]+)"\s*,/.exec(text);
    if (literal) return literal[1];

    // A local title is constant only when its single, unconditional literal
    // assignment precedes the call in this script block.
    const bindings = new Map<string, { order: number } | null>();
    const journal: { argument: { variable: string; order: number } | null } = { argument: null };
    let order = 0;
    walkStatements(parseBody(block.body), (stmt, conditions) => {
        order += 1;
        const assignment = /^(?:def_string\s+)?(\$[A-Za-z0-9_]+)\s*=\s*(.+)$/.exec(stmt.text);
        if (assignment) {
            const variable = assignment[1];
            bindings.set(variable, !bindings.has(variable) && conditions.length === 0 && /^"[^"]+"$/.test(assignment[2])
                ? { order }
                : null);
        }
        const call = /^~quest_journal\(\s*(\$[A-Za-z0-9_]+)\s*,/.exec(stmt.text);
        if (call && !journal.argument) journal.argument = { variable: call[1], order };
    });
    if (!journal.argument) return null;
    const { variable, order: callOrder } = journal.argument;
    const binding = bindings.get(variable);
    if (!binding || binding.order >= callOrder) return null;

    // Keep the literal's original whitespace; the structural reader normalizes
    // statement text. Ambiguous source matches are not title evidence.
    const values = [...text.matchAll(new RegExp(`\\${variable}\\s*=\\s*"([^"]+)"\\s*;`, 'g'))];
    return values.length === 1 ? values[0][1] : null;
}

function journalIndex(content: string) {
    const titles = new Map<string, { title: string; script: string }>();
    const root = `${content}/scripts/quests`;
    const walk = (dir: string) => {
        let names: string[] = [];
        try {
            names = fs.readdirSync(dir);
        } catch {
            return;
        }
        for (const name of names) {
            const full = `${dir}/${name}`;
            let stat;
            try {
                stat = fs.statSync(full);
            } catch {
                continue;
            }
            if (stat.isDirectory()) {
                walk(full);
                continue;
            }
            if (!name.endsWith('.rs2') || !name.includes('journal')) continue;
            const text = fs.readFileSync(full, 'utf8');
            for (const block of parseRs2Blocks(full.slice(content.length + 1), text)) {
                if (block.kind !== 'if_button') continue;
                const button = /^questlist:([A-Za-z0-9_]+)$/.exec(block.name);
                if (!button) continue;
                const title = journalTitle(block);
                if (title) titles.set(button[1], { title, script: block.span.file });
            }
        }
    };
    walk(root);
    return titles;
}

function firstVarpCall(calls: { component: string; progress: string; complete: string }[], component: string) {
    const found = calls.filter((call) => call.component === component);
    return found.find((call) => call.progress.startsWith('%')) ?? found[0] ?? null;
}
function questProgressFor377(calls: { progress: string }[], varpPack: ReadonlyMap<string, number>) {
    const expressions = [...new Set(calls.map((call) => call.progress))];
    const varps = [...new Set(expressions.flatMap((expression) => {
        const match = /^%([A-Za-z0-9_]+)$/.exec(expression);
        return match ? [match[1]] : [];
    }))];
    if (varps.length !== 1 || expressions.some((expression) => expression !== `%${varps[0]}` && expression !== '1')) {
        return {
            varp: expressions.length === 1 ? expressions[0] : expressions.join(' | '),
            varpId: -1,
            unknownSides: ['progress_operand'],
        };
    }
    const varp = varps[0];
    const varpId = varpPack.get(varp);
    if (varpId === undefined) return { varp, varpId: -1, unknownSides: ['varp_pack_id'] };
    return { varp, varpId, unknownSides: [] as string[] };
}

function questCompletionThreshold377(
    operand: string,
    constants: ReadonlyMap<string, number>,
    ambiguous: ReadonlySet<string>,
): number | null {
    const constant = /^\^([A-Za-z0-9_]+)$/.exec(operand);
    if (constant) return ambiguous.has(constant[1]) ? null : constants.get(constant[1]) ?? null;
    if (/^-?\d+$/.test(operand)) return integer(operand, `quest completion ${operand}`);
    const bitMask = /^sub\(\s*pow\(\s*2\s*,\s*\^([A-Za-z0-9_]+)\s*\)\s*,\s*1\s*\)$/.exec(operand);
    if (!bitMask || ambiguous.has(bitMask[1])) return null;
    const bits = constants.get(bitMask[1]);
    if (bits === undefined) return null;
    const value = 2 ** bits - 1;
    return Number.isSafeInteger(value) ? value : null;
}

function questCompletionFor377(
    component: string,
    calls: { complete: string }[],
    constants: ReadonlyMap<string, number>,
    ambiguous: ReadonlySet<string>,
) {
    if (calls.length === 0) {
        const name = `${component}_complete`;
        const complete = ambiguous.has(name) ? undefined : constants.get(name);
        return complete === undefined
            ? { complete: -1, unknownSides: ['completion_operand'] }
            : { complete, unknownSides: [] as string[] };
    }
    const values = calls.map((call) => questCompletionThreshold377(call.complete, constants, ambiguous));
    if (values.length === 0 || values.some((value) => value === null)) {
        return { complete: -1, unknownSides: ['completion_operand'] };
    }
    const unique = new Set(values);
    if (unique.size !== 1) return { complete: -1, unknownSides: ['completion_operand'] };
    return { complete: values[0]!, unknownSides: [] as string[] };
}

function questPointsFor377(
    component: string,
    calls: { complete: string }[],
    constants: ReadonlyMap<string, number>,
    ambiguous: ReadonlySet<string>,
) {
    const directName = `${component}_questpoints`;
    const direct = ambiguous.has(directName) ? undefined : constants.get(directName);
    if (direct !== undefined) return direct;
    const candidates = new Set(calls.flatMap((call) => {
        const stage = /^\^([A-Za-z0-9_]+)_complete$/.exec(call.complete);
        const name = stage && `${stage[1]}_questpoints`;
        const value = name && !ambiguous.has(name) ? constants.get(name) : undefined;
        return value === undefined ? [] : [value];
    }));
    return candidates.size === 1 ? [...candidates][0] : null;
}

function questIdentityRowsFor377(
    content: string,
    entries: { component: string; display: string; members: boolean; stub: boolean }[],
    calls: { component: string; progress: string; complete: string }[],
    constants: ReadonlyMap<string, number>,
    ambiguous: ReadonlySet<string>,
    varpPack: ReadonlyMap<string, number>,
    journals: Map<string, { title: string; script: string }>,
): QuestIdentityOutputRow[] {
    return entries.map((entry): QuestIdentityOutputRow => {
        const componentCalls = calls.filter((call) => call.component === entry.component);
        const progress = questProgressFor377(componentCalls, varpPack);
        const completion = questCompletionFor377(entry.component, componentCalls, constants, ambiguous);
        const questPoints = questPointsFor377(entry.component, componentCalls, constants, ambiguous);
        const requirements = requirementsFor(entry.component, content);
        const unknownSides = new Set([...progress.unknownSides, ...completion.unknownSides, 'requirements']);
        if (questPoints === null) unknownSides.add('quest_points');
        const journal = journals.get(entry.component);
        const incompleteIdentity = progress.unknownSides.length > 0 || completion.unknownSides.length > 0;
        return {
            id: entry.component,
            component: entry.component,
            display: entry.display,
            varp: progress.varp,
            varp_id: progress.varpId,
            complete: completion.complete,
            quest_points: questPoints ?? -1,
            completion_range_after_login: null,
            unknown_sides: [...unknownSides].sort(),
            requirements,
            members: entry.members,
            kind: entry.stub || incompleteIdentity ? 'stub' : 'quest',
            journal_title: journal?.title ?? null,
            journal_script: journal?.script ?? null,
        };
    });
}

function questVarpConfigName(text: string): string {
    const names = [...text.matchAll(/^\s*\[([A-Za-z0-9_]+)\]\s*$/gm)].map((match) => match[1]);
    if (names.length !== 1) throw new Error(`quest_barcrawl.varp: expected one varp section, got ${names.length}`);
    return names[0]!;
}

function barcrawlDisplay(text: string): string {
    const names = new Set([...text.matchAll(/"[^"\r\n]*\bdoing\s+([^"\r\n]+)"/g)]
        .map((match) => match[1].replace(/[.!?]+$/, '').trim())
        .filter((name) => /barcrawl/i.test(name)));
    if (names.size !== 1) throw new Error(`barcrawl: expected one source dialogue name, got ${names.size}`);
    return [...names][0]!;
}

function barcrawlIdentityFor377(content: string, varpPack: ReadonlyMap<string, number>): QuestIdentityOutputRow {
    const label = 'quest_barcrawl.constant';
    const constants = parseQuestConstants(requireGatherText(content, `scripts/quests/quest_barcrawl/configs/${label}`), label);
    const varp = questVarpConfigName(requireGatherText(content, 'scripts/quests/quest_barcrawl/configs/quest_barcrawl.varp'));
    const complete = constants.get(`${varp}_complete`);
    if (complete === undefined) throw new Error(`${label}: missing ^${varp}_complete`);
    if (constants.get(`${varp}_not_started`) === undefined) throw new Error(`${label}: missing ^${varp}_not_started`);
    const varpId = varpPack.get(varp);
    if (varpId === undefined) throw new Error(`quest_barcrawl.varp: %${varp} missing from varp.pack`);
    const questScript = requireGatherText(content, 'scripts/quests/quest_barcrawl/scripts/quest_barcrawl.rs2');
    scriptHas(questScript, new RegExp(`%${varp}\\b`), 'quest_barcrawl.rs2: missing barcrawl varp reference');
    const outpost = requireGatherText(content, 'scripts/areas/area_barbarian_outpost/scripts/barbarian_outpost_guard.rs2');
    scriptHas(outpost, new RegExp(`%${varp}\\s*=\\s*\\^${varp}_complete\\b`), 'barbarian_outpost_guard.rs2: missing completion write');
    const bartender = requireGatherText(content, 'scripts/areas/area_ardougne_east/scripts/bartender.rs2');
    const display = barcrawlDisplay(bartender);
    return {
        id: varp,
        component: varp,
        display,
        varp,
        varp_id: varpId,
        complete,
        quest_points: -1,
        completion_range_after_login: null,
        unknown_sides: ['quest_points', 'requirements'],
        requirements: emptyMustHave(),
        members: true,
        kind: 'miniquest',
        journal_title: null,
        journal_script: null,
    };
}


/** Every `[proc,<name>]` block in the selected scripts, keyed by name. Ambiguous names keep every definition. */
function procDefinitions(content: string) {
    const procs = new Map<string, Rs2Block[]>();
    for (const file of walkContentFiles(`${content}/scripts`, '.rs2')) {
        const relative = file.slice(content.length + 1);
        for (const block of parseRs2Blocks(relative, fs.readFileSync(file, 'utf8'))) {
            if (block.kind !== 'proc') continue;
            const known = procs.get(block.name);
            if (known) known.push(block);
            else procs.set(block.name, [block]);
        }
    }
    return procs;
}

/**
 * The one varp a progress proc returns when its single `return` is exactly a
 * bare `%varp` or `getbit_range(%varp, ...)`. Any other expression (a computed
 * value, two returns, or two varps) stays unresolved: a proc call is progress,
 * never a varp itself.
 */
function procProgressVarp(block: Rs2Block): string | null {
    const returns: string[] = [];
    walkStatements(parseBody(block.body), (stmt) => {
        if (/^return(?![A-Za-z0-9_$])/.test(stmt.text)) returns.push(stmt.text);
    });
    if (returns.length !== 1) return null;
    const value = /^return\s*\((.*)\)$/.exec(returns[0])?.[1] ?? /^return\s+(%[A-Za-z0-9_]+)$/.exec(returns[0])?.[1];
    if (value === undefined) return null;
    const names = new Set([...value.replace(/"[^"]*"/g, '""').matchAll(/%([A-Za-z0-9_]+)/g)].map((match) => match[1]));
    if (names.size !== 1) return null;
    const [varp] = [...names];
    if (value === `%${varp}`) return varp;
    // The call must be the whole value: its arguments (varp, start, end) hold no
    // parentheses, so `getbit_range(%foo, 0, 3) + (1)` cannot match.
    return new RegExp(`^getbit_range\\s*\\(\\s*%${varp}\\s*,[^()]*\\)$`).test(value) ? varp : null;
}

/** Resolve `~proc` to its backing varp; a missing, duplicated or ambiguous proc stays unresolved. */
function resolveProgressProc(procs: Map<string, Rs2Block[]>, operand: string) {
    const name = /^~([A-Za-z0-9_]+)/.exec(operand)?.[1];
    if (!name) return null;
    const blocks = procs.get(name);
    return blocks?.length === 1 ? procProgressVarp(blocks[0]) : null;
}

/** `^name = value` in the quest's own `scripts/quests/quest_<component>` constants; null when absent or contradictory. */
function questLocalConstant(content: string, component: string, name: string) {
    const root = `${content}/scripts/quests/quest_${component}`;
    if (!fs.existsSync(root)) return null;
    const values = new Set<number>();
    for (const file of walkContentFiles(root, '.constant')) {
        for (const raw of fs.readFileSync(file, 'utf8').split(/\r?\n/)) {
            const match = /^\^([A-Za-z0-9_]+)\s*=\s*(-?\d+)\s*(?:\/\/.*)?$/.exec(raw.trim());
            if (match && match[1] === name) values.add(integer(match[2], `^${name}`));
        }
    }
    return values.size === 1 ? [...values][0] : null;
}

type ProgressRange = { min: number; max: number };
type ProgressMetadata = {
    colour_authoritative: boolean;
    completion_range: ProgressRange | null;
    completion_range_after_login: ProgressRange | null;
    stage_domain: ProgressRange | null;
    transmission: 'posted_by_content' | 'not_transmitted' | 'unknown';
};

function progressConstants(content: string, sourceFiles: readonly string[]) {
    const values = new Map<string, number | null>();
    for (const file of sourceFiles) {
        if (!file.endsWith('.constant')) continue;
        const text = fs.readFileSync(`${content}/${file}`, 'utf8');
        for (const raw of text.split(/\r?\n/)) {
            const match = /^\^([A-Za-z0-9_]+)\s*=\s*(-?\d+)\s*(?:\/\/.*)?$/.exec(raw.trim());
            if (!match) continue;
            const value = integer(match[2], `^${match[1]}`);
            if (!values.has(match[1])) values.set(match[1], value);
            else if (values.get(match[1]) !== value) values.set(match[1], null);
        }
    }
    return values;
}

type ProgressWriter = { block: Rs2Block; line: number; right: string; nodes: Node[] | null };
type ProgressWriterCensus = { byVariable: Map<string, ProgressWriter[]>; blocks: Rs2Block[] };

export function questProgressWriters(content: string, sourceFiles: readonly string[]): ProgressWriterCensus {
    const byVariable = new Map<string, ProgressWriter[]>();
    const blocks: Rs2Block[] = [];
    const noConstants = new Map<string, number>();
    const add = (variable: string, block: Rs2Block, line: number, right: string, nodes: Node[] | null) => {
        const writers = byVariable.get(variable) ?? [];
        if (!writers.some((writer) => writer.block === block && writer.line === line && writer.right === right)) {
            writers.push({ block, line, right, nodes });
            byVariable.set(variable, writers);
        }
    };
    const addAssignment = (block: Rs2Block, line: number, text: string, nodes: Node[] | null) => {
        const code = text.trim().replace(/;$/, '').trim();
        const assignment = /^([%$][A-Za-z0-9_]+(?:\s*,\s*[%$][A-Za-z0-9_]+)*)\s*=\s*(.+)$/.exec(code);
        if (!assignment) return;
        // Multiple outputs do not prove which RHS value reaches this varp.
        const right = assignment[1].includes(',') ? code : assignment[2].trim();
        for (const target of assignment[1].matchAll(/%([A-Za-z0-9_]+)/g)) {
            add(target[1], block, line, right, nodes);
        }
    };
    for (const file of sourceFiles) {
        if (!file.endsWith('.rs2') || !productionScriptPath(file)) continue;
        const text = fs.readFileSync(`${content}/${file}`, 'utf8');
        for (const block of parseRs2Blocks(file, text)) {
            blocks.push(block);
            let nodes: Node[] | null = null;
            try {
                nodes = parseBody(block.body);
                for (const statement of parseProgressStatements(block, '', noConstants, nodes)) {
                    addAssignment(block, statement.line, statement.text, nodes);
                }
            } catch {
                // Physical assignment lines below still cover unparsed switch bodies.
            }
            for (const { line, text: raw } of block.body) {
                const code = stripComment(raw).trim().replace(/^case\s+[^:]+:\s*/, '');
                addAssignment(block, line, code, nodes);
            }
        }
    }
    return { byVariable, blocks };
}

function varpTransmissionIndex(content: string, sourceFiles: readonly string[]) {
    const states = new Map<string, { sawYes: boolean; sawNo: boolean; unknown: boolean }>();
    for (const file of sourceFiles) {
        if (!file.endsWith('.varp')) continue;
        let section: string | null = null;
        for (const raw of fs.readFileSync(`${content}/${file}`, 'utf8').split(/\r?\n/)) {
            const line = raw.trim();
            if (!line || line.startsWith('//')) continue;
            if (line.startsWith('[') && line.endsWith(']')) {
                section = line.slice(1, -1);
                if (!states.has(section)) states.set(section, { sawYes: false, sawNo: false, unknown: false });
                continue;
            }
            if (section === null || !line.startsWith('transmit=')) continue;
            const state = states.get(section)!;
            const value = line.slice('transmit='.length).trim();
            if (value === 'yes') state.sawYes = true;
            else if (value === 'no') state.sawNo = true;
            else state.unknown = true;
        }
    }
    const transmissions = new Map<string, ProgressMetadata['transmission']>();
    for (const [varp, state] of states) {
        transmissions.set(varp, state.unknown || (state.sawYes && state.sawNo)
            ? 'unknown'
            : state.sawYes ? 'posted_by_content' : 'not_transmitted');
    }
    return transmissions;
}


function lastLine(node: Node): number {
    if (node.kind === 'stmt') return node.line;
    const children = node.kind === 'if' ? [...node.then, ...node.els] : node.body;
    return children.reduce((last, child) => Math.max(last, lastLine(child)), node.line);
}

function hasDirectReturn(nodes: Node[]) {
    return nodes.some((node) => node.kind === 'stmt' && /^return\b/.test(node.text));
}

function guardedIncrementBound(
    nodes: Node[] | null,
    variable: string,
    writerLine: number,
    constants: Map<string, number | null>,
): number | null {
    if (!nodes) return null;
    let bound: number | null = null;
    const visit = (items: Node[]) => {
        for (const node of items) {
            if (node.kind === 'if') {
                if (
                    node.line < writerLine
                    && lastLine(node) < writerLine
                    && hasDirectReturn(node.then)
                    && !/[&]/.test(node.cond)
                ) {
                    const match = new RegExp(`%${variable}\\s*>=\\s*(?:\\^([A-Za-z0-9_]+)|(-?\\d+))`).exec(node.cond);
                    if (match) {
                        const value = match[1] ? constants.get(match[1]) : integer(match[2], `${variable} upper guard`);
                        if (typeof value === 'number') bound = bound === null ? value : Math.min(bound, value);
                    }
                }
                visit(node.then);
                visit(node.els);
            } else if (node.kind === 'while') {
                visit(node.body);
            }
        }
    };
    visit(nodes);
    return bound;
}

function resolvedConstantMap(constants: ReadonlyMap<string, number | null>): Map<string, number> {
    const resolved = new Map<string, number>();
    for (const [name, value] of constants) {
        if (value !== null) resolved.set(name, value);
    }
    return resolved;
}

function incrementStep(
    right: string,
    variable: string,
    constants: ReadonlyMap<string, number | null>,
): number | null {
    const increment = new RegExp(`^add\\(\\s*%${variable}\\s*,\\s*(.+?)\\s*\\)$`).exec(right);
    if (!increment) return null;
    const rhs = increment[1].trim();
    const literal = /^-?\d+$/.exec(rhs);
    const constant = /^\^([A-Za-z0-9_]+)$/.exec(rhs);
    const step = literal ? integer(literal[0], `${variable} increment`) : constant ? constants.get(constant[1]) : null;
    return typeof step === 'number' && Number.isSafeInteger(step) && step >= 1 ? step : null;
}

function stageDomain(
    variable: string,
    complete: number,
    constants: Map<string, number | null>,
    writersByVariable: Map<string, ProgressWriter[]>,
    resolveIncrementBound?: IncrementBoundResolver,
): ProgressMetadata['stage_domain'] {
    if (!variable) return null;
    let maximum = complete;
    let sawWriter = false;
    let safe = Number.isInteger(complete) && complete >= 0;
    for (const writer of writersByVariable.get(variable) ?? []) {
        sawWriter = true;
        const literal = /^(-?\d+)$/.exec(writer.right);
        const constant = /^\^([A-Za-z0-9_]+)$/.exec(writer.right);
        if (literal || constant) {
            const value = literal
                ? integer(literal[1], `${writer.block.span.file}:${writer.line}`)
                : constants.get(constant![1]);
            if (typeof value !== 'number' || value < 0) safe = false;
            else maximum = Math.max(maximum, value);
            continue;
        }
        const step = incrementStep(writer.right, variable, constants);
        if (step === null) {
            safe = false;
            continue;
        }
        const localBound = step === 1
            ? guardedIncrementBound(writer.nodes, variable, writer.line, constants)
            : null;
        const bound = localBound ?? resolveIncrementBound?.(writer.block, writer.line, variable, step) ?? null;
        if (bound === null || bound < 0) safe = false;
        else maximum = Math.max(maximum, bound);
    }
    if (!sawWriter || !safe) return null;
    return { min: 0, max: maximum };
}

export type ProgressWriterDomains = {
    (variable: string): ProgressRange | null;
    values(variable: string): ProgressRange[] | null;
    completed(variable: string, complete: number, findPossibleWriters?: PostCompletionWriterFinder): ProgressRange[] | null;
};

function counterIncrementBound(nodes: Node[], variable: string, line: number, constants: ReadonlyMap<string, number | null>): number | null {
    const compact = (text: string) => text.replace(/\s+/g, '');
    const increment = `%${variable}=add(%${variable},1)`;
    const occurrences: Stmt[] = [];
    walkStatements(nodes, (statement) => {
        if (statement.line === line && compact(statement.text) === increment) occurrences.push(statement);
    });
    const boundFor = (items: Node[], wanted: Stmt): number | null => {
        for (let index = 0; index < items.length; index += 1) {
            const node = items[index];
            if (node.kind === 'while' && node.body.includes(wanted)) {
                if (index < 3) return null;
                const needed = items[index - 3], available = items[index - 2], counter = items[index - 1];
                if (needed.kind !== 'stmt' || available.kind !== 'stmt' || counter.kind !== 'stmt') return null;
                const need = /^def_int(\$[A-Za-z0-9_]+)=calc\((\^[A-Za-z0-9_]+|-?\d+)-%([A-Za-z0-9_]+)\)$/.exec(compact(needed.text));
                const have = /^def_int(\$[A-Za-z0-9_]+)=inv_total\(inv,([A-Za-z0-9_]+)\)$/.exec(compact(available.text));
                const count = /^def_int(\$[A-Za-z0-9_]+)=min\((\$[A-Za-z0-9_]+),(\$[A-Za-z0-9_]+)\)$/.exec(compact(counter.text));
                if (!need || !have || !count || need[3] !== variable
                    || count[2] !== need[1] || count[3] !== have[1]
                    || new Set([count[1], need[1], have[1]]).size !== 3
                    || compact(node.cond) !== `${count[1]}>0`) return null;
                const bound = need[2].startsWith('^') ? constants.get(need[2].slice(1)) : Number(need[2]);
                if (typeof bound !== 'number' || !Number.isSafeInteger(bound) || bound < 0 || bound > 0x7fffffff) return null;
                const first = node.body[0];
                const inventory = first?.kind === 'stmt' && compact(first.text) === `inv_del(inv,${have[2]},1)`;
                const offset = inventory ? 1 : 0;
                const decrement = node.body[offset + 1];
                if (node.body.length !== offset + 2 || node.body[offset] !== wanted
                    || decrement?.kind !== 'stmt'
                    || compact(decrement.text) !== `${count[1]}=sub(${count[1]},1)`) return null;
                return bound;
            }
            const children = node.kind === 'if' ? [node.then, node.els] : node.kind === 'while' ? [node.body] : [];
            for (const child of children) {
                const bound = boundFor(child, wanted);
                if (bound !== null) return bound;
            }
        }
        return null;
    };
    let maximum = 0;
    if (occurrences.length === 0) return null;
    for (const occurrence of occurrences) {
        const bound = boundFor(nodes, occurrence);
        if (bound === null) return null;
        maximum = Math.max(maximum, bound);
    }
    return maximum;
}

/** Prove domains from the full writer census, retaining constant writes in opaque control syntax. */
function progressWriterDomainsFromCensus(
    constants: ReadonlyMap<string, number | null>,
    census: ProgressWriterCensus,
): ProgressWriterDomains {
    const unaccounted = new Set<string>();
    const noConstants = new Map<string, number>();
    const possibleWrites = (text: string) => {
        const code = stripComment(text).trim().replace(/^case\s+[^:]+:\s*/, '');
        const variables = new Set<string>();
        const lhs = /^([%$][A-Za-z0-9_]+(?:\s*,\s*[%$][A-Za-z0-9_]+)*)\s*(?:=(?!=)|[+*/-]=|\+\+|--)/.exec(code);
        if (lhs) {
            for (const match of lhs[1].matchAll(/%([A-Za-z0-9_]+)/g)) variables.add(match[1]);
        }
        const inline = /(?:[;{}]|\)|\belse\b)\s*%([A-Za-z0-9_]+)\s*(?:=(?!=)|[+*/-]=|\+\+|--)/g;
        for (const match of code.matchAll(inline)) variables.add(match[1]);
        const prefix = /(?:^|[;{}])\s*(?:\+\+|--)\s*%([A-Za-z0-9_]+)/g;
        for (const match of code.matchAll(prefix)) variables.add(match[1]);
        return variables;
    };
    const accountWrites = (text: string, block: Rs2Block, line: number, allowParsedWrites = false) => {
        const code = stripComment(text).trim().replace(/^case\s+[^:]+:\s*/, '');
        const assignment = /^([%$][A-Za-z0-9_]+(?:\s*,\s*[%$][A-Za-z0-9_]+)*)\s*=(?!=)\s*(.+)$/.exec(code);
        const targets = new Set(assignment ? [...assignment[1].matchAll(/%([A-Za-z0-9_]+)/g)].map((match) => match[1]) : []);
        const knownAtLine = (variable: string) => (census.byVariable.get(variable) ?? [])
            .some((writer) => writer.block === block && writer.line === line);
        for (const variable of possibleWrites(text)) {
            if (!targets.has(variable) && !(allowParsedWrites && knownAtLine(variable))) unaccounted.add(variable);
        }
    };
    for (const block of census.blocks) {
        try {
            for (const statement of parseProgressStatements(block, '', noConstants)) {
                accountWrites(statement.text, block, statement.line);
            }
        } catch {
            // The physical lines below still cover direct writes in opaque control syntax.
        }
        // A parsed statement can expose another write on the same line.
        // Only the raw control line may borrow its known AST assignments.
        for (const raw of block.body) accountWrites(raw.text, block, raw.line, true);
    }
    const resolvedConstants = resolvedConstantMap(constants);
    const resolveIncrementBound = createIncrementBoundResolver(census.blocks, resolvedConstants);
    const domain = (variable: string): ProgressRange | null => {
        const writers = census.byVariable.get(variable) ?? [];
        if (writers.length === 0 || unaccounted.has(variable)) return null;
        let maximum = 0;
        for (const writer of writers) {
            const literal = /^-?\d+$/.test(writer.right);
            const constant = /^\^([A-Za-z0-9_]+)$/.exec(writer.right);
            let bound: number | null | undefined = literal ? Number(writer.right) : constant ? constants.get(constant[1]) : null;
            if (!literal && !constant) {
                const step = incrementStep(writer.right, variable, constants);
                if (step !== null) {
                    const loopBound = step === 1 && writer.nodes
                        ? counterIncrementBound(writer.nodes, variable, writer.line, constants)
                        : null;
                    bound = loopBound ?? resolveIncrementBound(writer.block, writer.line, variable, step);
                }
            }
            if (typeof bound !== 'number' || !Number.isSafeInteger(bound) || bound < 0 || bound > 0x7fffffff) return null;
            maximum = Math.max(maximum, bound);
        }
        return { min: 0, max: maximum };
    };
    const merge = (ranges: ProgressRange[]) => {
        const result: ProgressRange[] = [];
        for (const range of ranges.sort((a, b) => a.min - b.min || a.max - b.max)) {
            const previous = result.at(-1);
            if (previous && range.min <= previous.max + 1) previous.max = Math.max(previous.max, range.max);
            else result.push({ ...range });
        }
        return result;
    };
    const value = (right: string) => /^-?\d+$/.test(right)
        ? Number(right) : resolvedConstants.get(/^\^([A-Za-z0-9_]+)$/.exec(right)?.[1] ?? '');
    const values = (variable: string): ProgressRange[] | null => {
        const bounds = domain(variable);
        if (bounds === null) return null;
        return merge([{ min: 0, max: 0 }, ...(census.byVariable.get(variable) ?? []).map((writer) => {
            const literal = value(writer.right);
            return literal === undefined ? { min: 0, max: bounds.max } : { min: literal, max: literal };
        })]);
    };
    const completed = (
        variable: string,
        complete: number,
        existingFinder?: PostCompletionWriterFinder,
    ): ProgressRange[] | null => {
        const bounds = domain(variable);
        if (bounds === null || !Number.isSafeInteger(complete) || complete <= 0) return null;
        const writers = census.byVariable.get(variable)!;
        const findPossibleWriters = existingFinder ?? createPostCompletionWriterFinder(census.blocks, resolvedConstants);
        let ranges: ProgressRange[] = [];
        for (const writer of writers) {
            const literal = value(writer.right);
            if (literal !== undefined && literal >= complete) ranges.push({ min: literal, max: literal });
            else if (literal === undefined && bounds.max >= complete) ranges.push({ min: complete, max: bounds.max });
        }
        ranges = merge(ranges);
        if (ranges.length === 0) return null;
        for (let pass = 0; pass <= writers.length; pass += 1) {
            const additions: ProgressRange[] = [];
            for (const range of ranges) {
                for (const writer of findPossibleWriters(
                    variable, range, writers, undefined, undefined, true,
                )) {
                    const literal = value(writer.right);
                    if (literal !== undefined) additions.push({ min: literal, max: literal });
                    else additions.push({ min: Math.min(range.min + 1, bounds.max), max: bounds.max });
                }
            }
            const next = merge([...ranges, ...additions]);
            if (JSON.stringify(next) === JSON.stringify(ranges)) return ranges;
            ranges = next;
        }
        return null;
    };
    return Object.assign(domain, { completed, values });
}

/** Capture every production writer once; an opaque or unbounded write leaves its domain unknown. */
export function captureProgressWriterDomains(content: string): ProgressWriterDomains {
    const files = questIdentityAnalysisFiles(content);
    const constants = progressConstants(content, files);
    const census = questProgressWriters(content, files);
    return progressWriterDomainsFromCensus(constants, census);
}

function exactColourHelper(questsText: string) {
    const blocks = parseRs2Blocks('scripts/general/scripts/quests.rs2', questsText)
        .filter((block) => block.kind === 'proc' && block.name === 'send_quest_progress_colour');
    if (blocks.length !== 1) return false;
    const block = blocks[0];
    const lines = block.body.map(({ text }) => stripComment(text).trim()).filter(Boolean);
    return block.params.replace(/\s+/g, ' ').trim() === '(component $component, int $progress, int $complete_progress)'
        && JSON.stringify(lines) === JSON.stringify([
            'if ($progress = 0) {',
            'if_setcolour($component, ^red_rgb);',
            '} else if ($progress >= $complete_progress) {',
            'if_setcolour($component, ^green_rgb);',
            '} else {',
            'if_setcolour($component, ^yellow_rgb);',
            '}',
        ]);
}

function progressMetadata(
    quest: string,
    component: string,
    variable: string,
    complete: number,
    calls: { component: string; progress: string; complete: string }[],
    helperIsExact: boolean,
    transmissions: ReadonlyMap<string, ProgressMetadata['transmission']>,
    constants: Map<string, number | null>,
    writersByVariable: Map<string, ProgressWriter[]>,
    resolveIncrementBound?: IncrementBoundResolver,
): ProgressMetadata {
    const transmission = transmissions.get(variable) ?? 'unknown';
    const domain = stageDomain(variable, complete, constants, writersByVariable, resolveIncrementBound);
    const rows = calls.filter((call) => call.component === component);
    const direct = rows.length === 1
        && rows[0].progress === `%${variable}`
        && rows[0].complete === `^${quest}_complete`;
    return {
        colour_authoritative: direct
            && helperIsExact
            && transmission === 'not_transmitted'
            && domain !== null,
        completion_range: direct && helperIsExact && transmission === 'not_transmitted' && domain !== null
            ? { min: complete, max: domain.max } : null,
        completion_range_after_login: null,
        stage_domain: domain,
        transmission,
    };
}
function closePostCompletionRange(
    blocks: readonly Rs2Block[],
    variable: string,
    initial: ProgressRange,
    constants: ReadonlyMap<string, number>,
    candidates: readonly ProgressWriter[],
    completionPrerequisite: string | null,
    domainForVariable: (name: string) => ProgressRange | null,
    stageDomain: ProgressRange,
    afterFreshLogin: boolean,
    findPossibleWriters: PostCompletionWriterFinder,
) {
    let range = initial;
    let hasPossibleWriters = false;
    for (;;) {
        const possible = findPossibleWriters(
            variable,
            range,
            candidates,
            completionPrerequisite,
            domainForVariable,
            afterFreshLogin,
        );
        if (possible.length > 0) hasPossibleWriters = true;
        let min = range.min;
        let max = range.max;
        let unknown = false;
        for (const writer of possible) {
            const literal = /^-?\d+$/.test(writer.right) ? Number(writer.right) : undefined;
            const constant = /^\^([A-Za-z0-9_]+)$/.exec(writer.right);
            const value = literal ?? (constant ? constants.get(constant[1]) : undefined);
            if (value === undefined) {
                unknown = true;
                break;
            }
            min = Math.min(min, value);
            max = Math.max(max, value);
        }
        if (unknown) return { range: stageDomain, hasPossibleWriters: true };
        if (min === range.min && max === range.max) return { range, hasPossibleWriters };
        range = { min, max };
    }
}

function guideStageKeyProofs(
    content: string,
    revision: number,
    row: { id: string; component: string; varp: string; journal_script: string | null; stage_domain: ProgressRange | null },
    constants: ReadonlyMap<string, number>,
    values: readonly ProgressRange[] | null,
): JournalStageKeyProof[] {
    const guide = new URL(`../../../crates/script/paths/${revision}/${row.id}.json`, import.meta.url);
    if (!row.journal_script || !row.stage_domain || values === null || !fs.existsSync(guide)) return [];
    const document = JSON.parse(fs.readFileSync(guide, 'utf8')) as {
        roles?: { progress?: { rules?: { stage: string; all?: string[]; any?: string[] }[] } }[];
    };
    const text = stripComments(fs.readFileSync(path.join(content, row.journal_script), 'utf8'));
    const blocks = parseRs2Blocks(row.journal_script, text)
        .filter((block) => block.kind === 'if_button' && block.name === `questlist:${row.component}`);
    if (blocks.length !== 1) return [];
    const body = switchIntAsIf(blocks[0].body);
    if (body === null) return [];
    let nodes: Node[];
    try {
        nodes = parseBody(body);
    } catch {
        return [];
    }
    const lines = new Set(body.map((line) => line.line));
    return (document.roles ?? []).flatMap((role) => (role.progress?.rules ?? []).flatMap((rule) => {
        const proof = proveJournalStageKey(
            nodes, row.varp, constants, values, lines, row.id, rule.stage, rule.all ?? [], rule.any ?? [],
        );
        return proof ? [proof] : [];
    }));
}


export function extractQuestIdentityFacts(content: string, revision: number) {
    const quests = requireGatherText(content, 'scripts/general/scripts/quests.rs2');
    const constants = parseQuestConstants(requireGatherText(content, 'scripts/general/configs/quest.constant'));
    const questlistPath = revision === 377 ? 'scripts/interfaces/questlist.if' : 'scripts/player/interfaces/questlist.if';
    const questlistText = requireGatherText(content, questlistPath);
    const listEntries = parseQuestListEntries(questlistText);
    const varpPack = parsePack(requireGatherText(content, 'pack/varp.pack'));
    if (varpPack.size === 0) throw new Error('pack/varp.pack: required file missing ids');
    const calls = parseQuestColourCalls(quests);
    const helperIsExact = exactColourHelper(quests);
    const journals = journalIndex(content);
    if (revision === 377) {
        const questConstants = questConstantsFor377(content, constants);
        const rows = questIdentityRowsFor377(
            content,
            listEntries,
            calls,
            questConstants.values,
            questConstants.ambiguous,
            varpPack,
            journals,
        );
        const barcrawl = barcrawlIdentityFor377(content, varpPack);
        if (!rows.some((row) => row.id === barcrawl.id)) rows.push(barcrawl);
        if (rows.length === 0) throw new Error('quest_identity: no extracted rows');
        if (rows.some((row) => row.requirements.qualification !== 'partial' || row.requirements.unknown_as_satisfied)) {
            throw new Error('quest_identity: requirements must stay partial');
        }
        return { rows, coverage: [] };
    }
    const sourceFiles = questIdentityAnalysisFiles(content);
    const transmissions = varpTransmissionIndex(content, sourceFiles);
    const progressConstantMap = progressConstants(content, sourceFiles);
    const progressSources = questProgressWriters(content, sourceFiles);
    const progressWriterIndex = progressSources.byVariable;
    const resolveIncrementBound = createIncrementBoundResolver(
        progressSources.blocks,
        resolvedConstantMap(progressConstantMap),
    );
    const progressWriterDomains = progressWriterDomainsFromCensus(progressConstantMap, progressSources);
    const displays = parseQuestListText(questlistText);
    const seedIds = new Set(QUEST_IDENTITY_SEEDS.map((seed) => seed.id));
    const rows = QUEST_IDENTITY_SEEDS.map((seed) => {
        const found = calls.filter((call) => call.component === seed.component);
        if (found.length === 0) throw new Error(`quest_identity: no extracted rows; quests.rs2 has no colour call for ${seed.id}`);
        if (found.length !== 1) throw new Error(`quests.rs2: dual binding for ${seed.id}`);
        const call = found[0];
        const progress = /^%([A-Za-z0-9_]+)$/.exec(call.progress);
        if (!progress) {
            const why = call.progress.startsWith('~') ? 'proc operand' : 'not a %varp';
            throw new Error(`quests.rs2: ${seed.id} ${why} ${call.progress}`);
        }
        const varp = progress[1];
        const varpId = varpPack.get(varp);
        if (varpId === undefined) throw new Error(`quests.rs2: ${seed.id} colour operand %${varp} is absent from varp.pack`);
        const stem = `^${seed.id}_complete`;
        if (call.complete !== stem) {
            const why = call.complete.includes('(') || call.complete.includes(',') ? 'computed complete' : 'constant stem';
            throw new Error(`quests.rs2: ${seed.id} ${why} ${call.complete}`);
        }
        const complete = constants.get(`${seed.id}_complete`);
        const questPoints = constants.get(`${seed.id}_questpoints`);
        if (complete === undefined) throw new Error(`quest.constant: missing ^${seed.id}_complete`);
        if (questPoints === undefined) throw new Error(`quest.constant: missing ^${seed.id}_questpoints`);
        const metadata = progressMetadata(
            seed.id, seed.component, varp, complete, calls, helperIsExact, transmissions, progressConstantMap, progressWriterIndex, resolveIncrementBound,
        );
        const display = displays.get(seed.component);
        if (!display) throw new Error(`questlist.if: missing text= for ${seed.component}`);
        const list = listEntries.find((entry) => entry.component === seed.component);
        const journal = journals.get(seed.component);
        return {
            id: seed.id,
            component: seed.component,
            display,
            varp,
            varp_id: varpId,
            complete,
            quest_points: questPoints,
            colour_authoritative: metadata.colour_authoritative,
            completion_range: metadata.completion_range,
            completion_range_after_login: metadata.completion_range_after_login,
            stage_domain: metadata.stage_domain,
            transmission: metadata.transmission,
            unknown_sides: [] as string[],
            requirements: requirementsFor(seed.id, content),
            members: list?.members ?? false,
            kind: 'quest',
            journal_title: journal?.title ?? null,
            journal_script: journal?.script ?? null,
        };
    });
    let procIndex: Map<string, Rs2Block[]> | null = null;
    for (const entry of listEntries) {
        if (seedIds.has(entry.component)) continue;
        if (revision === 274 && entry.component === 'routequest') continue;
        const call = firstVarpCall(calls, entry.component);
        let varp = '';
        let varpId = -1;
        let complete = 0;
        const unresolved: string[] = [];
        if (call) {
            const progress = /^%([A-Za-z0-9_]+)$/.exec(call.progress);
            if (progress) {
                varp = progress[1];
                varpId = varpPack.get(varp) ?? -1;
            } else if (call.progress.startsWith('~')) {
                const resolved = resolveProgressProc((procIndex ??= procDefinitions(content)), call.progress);
                const resolvedId = resolved === null ? undefined : varpPack.get(resolved);
                if (resolved !== null && resolvedId !== undefined) {
                    varp = resolved;
                    varpId = resolvedId;
                } else {
                    varp = call.progress;
                    unresolved.push(`progress operand ${call.progress} does not resolve to one varp in pack/varp.pack`);
                }
            } else {
                varp = call.progress;
                unresolved.push(`progress operand ${call.progress} is not a %varp or a proc`);
            }
            if (call.complete.startsWith('^')) {
                const name = call.complete.slice(1);
                const known = constants.get(name);
                const local = known === undefined ? questLocalConstant(content, entry.component, name) : null;
                if (known !== undefined) complete = known;
                else if (local !== null) complete = local;
                else unresolved.push(`complete constant ${call.complete} is not in quest.constant or the quest's own .constant`);
            } else {
                unresolved.push(`complete operand ${call.complete} is not a constant`);
            }
        } else {
            unresolved.push('no colour call; the varp stays empty');
        }
        if (unresolved.length > 0) {
            console.warn(`quest_identity: ${entry.component} unresolved: ${unresolved.join('; ')}; kept today's row values`);
        }
        const questPoints = entry.component === 'fortress'
            ? (constants.get('blackknight_questpoints') ?? 0)
            : (constants.get(`${entry.component}_questpoints`) ?? 0);
        const metadata = progressMetadata(
            entry.component, entry.component, varp, complete, calls, helperIsExact, transmissions, progressConstantMap, progressWriterIndex, resolveIncrementBound,
        );
        const journal = journals.get(entry.component);
        rows.push({
            id: entry.component,
            component: entry.component,
            display: entry.display,
            varp,
            varp_id: varpId,
            complete,
            quest_points: questPoints,
            colour_authoritative: metadata.colour_authoritative,
            completion_range: metadata.completion_range,
            completion_range_after_login: metadata.completion_range_after_login,
            stage_domain: metadata.stage_domain,
            transmission: metadata.transmission,
            unknown_sides: [],
            requirements: emptyMustHave(),
            members: entry.members,
            kind: entry.stub ? 'stub' : 'quest',
            journal_title: journal?.title ?? null,
            journal_script: journal?.script ?? null,
        });
    }
    if (listEntries.length >= 60 && !rows.some((row) => row.id === 'barcrawl')) {
        rows.push({
            id: 'barcrawl',
            component: 'barcrawl',
            display: "Alfred Grimhand's Barcrawl",
            varp: 'barcrawl',
            varp_id: varpPack.get('barcrawl') ?? 77,
            complete: 2,
            quest_points: 0,
            colour_authoritative: false,
            completion_range: null,
            completion_range_after_login: null,
            stage_domain: null,
            transmission: 'unknown',
            unknown_sides: [],
            requirements: emptyMustHave(),
            members: true,
            kind: 'miniquest',
            journal_title: null,
            journal_script: null,
        });
    }
    if (rows.length === 0) throw new Error('quest_identity: no extracted rows');
    const postWriterConstants = new Map<string, number>();
    for (const [name, value] of progressConstantMap) {
        if (value !== null) postWriterConstants.set(name, value);
    }
    const prerequisiteDomainCache = new Map<string, ProgressMetadata['stage_domain']>();
    const prerequisiteDomainForVariable = (variable: string) => {
        if (prerequisiteDomainCache.has(variable)) return prerequisiteDomainCache.get(variable) ?? null;
        const domain = progressWriterDomains(variable);
        prerequisiteDomainCache.set(variable, domain);
        return domain;
    };
    const completionDomains = new Map<(typeof rows)[number], ProgressRange[] | null>();
    for (const row of rows) {
        const initial = row.completion_range;
        let findPossibleWriters: PostCompletionWriterFinder | undefined;
        if (initial && row.stage_domain) {
            const writers = progressWriterIndex.get(row.varp) ?? [];
            const completionPrerequisite = questCompletionPrerequisites(
                progressSources.blocks, row.component, postWriterConstants,
            );
            findPossibleWriters = createPostCompletionWriterFinder(
                progressSources.blocks, postWriterConstants,
            );
            const ordinary = closePostCompletionRange(
                progressSources.blocks,
                row.varp,
                initial,
                postWriterConstants,
                writers,
                completionPrerequisite,
                prerequisiteDomainForVariable,
                row.stage_domain,
                false,
                findPossibleWriters,
            );
            row.completion_range = ordinary.range;
            if (ordinary.hasPossibleWriters) row.colour_authoritative = false;
            const afterLogin = closePostCompletionRange(
                progressSources.blocks,
                row.varp,
                { min: row.complete, max: row.complete },
                postWriterConstants,
                writers,
                completionPrerequisite,
                prerequisiteDomainForVariable,
                row.stage_domain,
                true,
                findPossibleWriters,
            );
            row.completion_range_after_login = afterLogin.range;
        }
        const directProgress = helperIsExact
            && calls.filter((call) => call.component === row.component).length === 1
            && calls.some((call) => call.component === row.component && call.progress === `%${row.varp}`);
        if (directProgress) {
            findPossibleWriters ??= createPostCompletionWriterFinder(
                progressSources.blocks, postWriterConstants,
            );
            completionDomains.set(
                row,
                progressWriterDomains.completed(row.varp, row.complete, findPossibleWriters),
            );
        }
    }
    if (rows.some((row) => row.requirements.qualification !== 'partial' || row.requirements.unknown_as_satisfied)) {
        throw new Error('quest_identity: requirements must stay partial');
    }
    const coverage: {
        class: 'revision-absent';
        alias: string;
        on_revision: number;
        copied: false;
        reason: string;
    }[] = [];
    if (revision === 274 && !varpPack.has('routequest')) {
        coverage.push({
            class: 'revision-absent',
            alias: 'routequest',
            on_revision: 274,
            copied: false,
            reason: '289-only quest, not copied onto 274',
        });
    }
    const facts = {
        rows: rows.map((row) => ({
            ...row,
            completion_domain: completionDomains.get(row) ?? null,
            journal_stage_keys: guideStageKeyProofs(
                content, revision, row, postWriterConstants, progressWriterDomains.values(row.varp),
            ),
        })),
        coverage,
    };
    if (JSON.stringify(facts).includes('family-unavailable')) throw new Error('quest_identity: must not emit family-unavailable');
    return facts;
}
