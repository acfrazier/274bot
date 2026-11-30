import fs from 'node:fs';
import path from 'node:path';
import { resolveInterfaceAliases } from './dialogue-ui.ts';
import { parseRs2Blocks, parseSections, spanRef, stripComment, walkContent, type Rs2Block, type Span } from './gathering-content.ts';
import { parseBody, walkStatements, type Node } from './gathering-rs2.ts';

/**
 * Four-dial combination locks: the Tribal Totem security door (`tribal_door2`) and the Fremennik Seer's door
 * (`combolockdoor`). Both interfaces are driven by the same shape of script, and everything the Quester needs to
 * operate them is read from that script, never copied by hand:
 *
 * - the dial text, up, down and confirm components (`[if_button,<interface>:com_N]` rows and the dial label's
 *   `if_settext`; the packed ids come from `pack/interface.pack`);
 * - the letter wheel (`enum alphabet`) and its wrap (`calc_tribaldoor_value`);
 * - every accepted combination, with the riddle number that selects it (`$riddle_id = N`) when the lock belongs to
 *   a riddle door, and the riddle text the door shows (the `~mesbox` pages of the label that switches on the same
 *   riddle expression);
 * - the menu option that leads to the riddle (`~p_choice3_header` answer whose case runs that label);
 * - the message the confirm script sends on success and on failure;
 * - the label of the pause button that every `~mesbox` page carries (`message1`..`message5`), which the client
 *   reads back as one more text line of the page.
 *
 * Anything that does not match the finite shape throws: a changed script must be read again, not guessed.
 */
export type CombinationAnswerFact = {
    /** The riddle that selects this combination, or null for a lock with one fixed combination. */
    riddle: number | null;
    /** The raw `~mesbox` strings of the riddle (`|` is the content's line break); empty without a riddle. */
    pages: string[];
    /** The four dial values, dial 1 first. A value indexes the alphabet. */
    dials: number[];
};

export type CombinationLockFact = {
    interface: string;
    interface_id: number;
    dial_text: number[];
    dial_down: number[];
    dial_up: number[];
    confirm: number;
    /** The letter the dial shows for each dial value. */
    alphabet: string[];
    solved_message: string;
    failed_message: string;
    /** The door menu answer that shows the riddle then opens the lock; null for a lock with no riddle. */
    read_option: string | null;
    /** The `~mesbox` page the door shows just before that menu; null for a lock with no riddle. */
    intro_page: string | null;
    /** The text of the pause button of a `~mesbox` page; the client reads it back as a line of the page. */
    continue_label: string;
    answers: CombinationAnswerFact[];
    /** Content spans the facts were read from. */
    source: string[];
};

export type CombinationLockFacts = { locks: CombinationLockFact[] };

const DIALS = 4;

type Located = { block: Rs2Block; nodes: Node[] };

const squash = (text: string) => text.replace(/\s+/g, ' ').trim();

function located(block: Rs2Block): Located {
    return { block, nodes: parseBody(block.body) };
}

function fail(lock: string, why: string): never {
    throw new Error(`combination_locks: ${lock}: ${why}`);
}

/** The string literal of a whole `mes("...")` statement, or null. */
function mesText(text: string): string | null {
    const match = /^mes\("((?:[^"\\]|\\.)*)"\)$/.exec(text);
    return match ? match[1] : null;
}

/** `[if_button,<interface>:com_N] @<label>(<dial>, <change>);` rows of one file, as raw facts. */
type ArrowRow = { interfaceAlias: string; component: string; label: string; dial: number; change: number };

function arrowRows(blocks: Rs2Block[]): ArrowRow[] {
    const rows: ArrowRow[] = [];
    for (const block of blocks) {
        if (block.kind !== 'if_button') continue;
        const target = /^([a-z0-9_]+):(com_\d+)$/.exec(block.name);
        const code = block.body.map((line) => stripComment(line.text).trim()).filter((line) => line !== '');
        if (!target || code.length !== 1) continue;
        const call = /^@([a-z0-9_]+)\(\s*(\d+)\s*,\s*(-?1)\s*\)\s*;?$/.exec(code[0]);
        if (!call) continue;
        rows.push({ interfaceAlias: target[1], component: target[2], label: call[1], dial: Number(call[2]), change: Number(call[3]) });
    }
    return rows;
}

function alphabet(content: string): string[] {
    const found: { file: string; letters: string[] }[] = [];
    for (const file of walkContent(content, 'scripts', ['.enum'])) {
        const sections = parseSections(file, fs.readFileSync(path.join(content, file), 'utf8'));
        for (const section of sections) {
            if (section.name !== 'alphabet') continue;
            if (section.props.get('inputtype')?.join() !== 'int' || section.props.get('outputtype')?.join() !== 'string') {
                fail('alphabet', `${file}: enum alphabet is not int to string`);
            }
            const letters: string[] = [];
            for (const row of section.props.get('val') ?? []) {
                const match = /^(\d+),([A-Z])$/.exec(row);
                if (!match || Number(match[1]) !== letters.length) fail('alphabet', `${file}: enum alphabet row ${row} is not the next letter`);
                letters.push(match[2]);
            }
            found.push({ file, letters });
        }
    }
    if (found.length !== 1) fail('alphabet', `expected one enum alphabet, found ${found.length}`);
    if (found[0].letters.length < 2) fail('alphabet', 'enum alphabet has fewer than two letters');
    return found[0].letters;
}

function onlyIf(nodes: Node[]): Node & { kind: 'if' } | null {
    return nodes.length === 1 && nodes[0].kind === 'if' ? nodes[0] : null;
}

/** `calc_tribaldoor_value`: `> last` wraps to 0 and `< 0` wraps to `last`, so the wheel has `size` positions. */
function checkWheel(lock: string, proc: Located, size: number) {
    const top = onlyIf(proc.nodes.filter((node) => !(node.kind === 'stmt' && /^(def_int \$stage = |return\b)/.test(node.text))));
    const ok = top
        && top.cond === `$stage > ${size - 1}`
        && top.then.length === 1 && top.then[0].kind === 'stmt' && top.then[0].text === '$stage = 0'
        && top.els.length === 1 && top.els[0].kind === 'if'
        && top.els[0].cond === '$stage < 0'
        && top.els[0].then.length === 1 && top.els[0].then[0].kind === 'stmt' && top.els[0].then[0].text === `$stage = ${size - 1}`;
    if (!ok) fail(lock, `${proc.block.name} is not a ${size}-letter wheel`);
}

type Tuple = { dials: number[]; riddle: number | null; thenNodes: Node[]; siblings: Node[]; index: number };

/**
 * Every `if (~<get>(1) = a & ~<get>(2) = b & ...)` in the confirm script, with the `$riddle_id = N` it sits under.
 * The riddle variable is the one the script defines from the riddle expression.
 */
function collectTuples(nodes: Node[], getter: string, riddleVar: string | null, riddle: number | null, out: Tuple[]) {
    nodes.forEach((node, index) => {
        if (node.kind !== 'if') return;
        const select = riddleVar === null ? null : new RegExp(`^\\${riddleVar} = (\\d+)$`).exec(node.cond);
        if (select) {
            collectTuples(node.then, getter, riddleVar, Number(select[1]), out);
            collectTuples(node.els, getter, riddleVar, riddle, out);
            return;
        }
        const parts = node.cond.split(' & ');
        const dials: number[] = [];
        parts.forEach((part, dial) => {
            const match = new RegExp(`^~${getter}\\((\\d+)\\) = (\\d+)$`).exec(part);
            if (match && Number(match[1]) === dial + 1) dials.push(Number(match[2]));
        });
        if (parts.length === DIALS && dials.length === DIALS) {
            out.push({ dials, riddle, thenNodes: node.then, siblings: nodes, index });
            return;
        }
        collectTuples(node.then, getter, riddleVar, riddle, out);
        collectTuples(node.els, getter, riddleVar, riddle, out);
    });
}

/** The single `mes("...")` of a node list (statements only), or null when there is none or more than one. */
function soleMessage(nodes: Node[]): string | null {
    const messages = nodes.flatMap((node) => (node.kind === 'stmt' && mesText(node.text) !== null ? [mesText(node.text)!] : []));
    return messages.length === 1 ? messages[0] : null;
}

function findIf(nodes: Node[], cond: string): (Node & { kind: 'if' }) | null {
    for (const node of nodes) {
        if (node.kind === 'if') {
            if (node.cond === cond) return node;
            const inner = findIf(node.then, cond) ?? findIf(node.els, cond);
            if (inner) return inner;
        } else if (node.kind === 'while') {
            const inner = findIf(node.body, cond);
            if (inner) return inner;
        }
    }
    return null;
}

function statements(nodes: Node[]): string[] {
    const out: string[] = [];
    walkStatements(nodes, (stmt) => out.push(stmt.text));
    return out;
}

function stringLiteral(text: string): string {
    return JSON.parse(`"${text}"`) as string;
}

/** The riddle pages: `case N : ~mesbox("..."); ~mesbox("...");` of `switch_int(<expr>) { ... }`. */
function riddlePages(lock: string, statementsInFile: { block: Rs2Block; text: string }[], expr: string) {
    const found: { block: Rs2Block; pages: Map<number, string[]> }[] = [];
    const head = `switch_int(${expr}) {`;
    for (const { block, text } of statementsInFile) {
        if (!text.startsWith(head)) continue;
        const body = text.slice(head.length, text.lastIndexOf('}'));
        const pages = new Map<number, string[]>();
        for (const part of body.split(/(?:^|;)\s*case\s+/).slice(1)) {
            const match = /^(\d+)\s*:\s*(.*)$/s.exec(part);
            if (!match) fail(lock, `${block.name}: unreadable riddle case`);
            const strings = [...match[2].matchAll(/~mesbox\("((?:[^"\\]|\\.)*)"\)/g)].map((m) => stringLiteral(m[1]));
            if (strings.length === 0) fail(lock, `${block.name}: riddle case ${match[1]} shows no mesbox`);
            if (pages.has(Number(match[1]))) fail(lock, `${block.name}: riddle case ${match[1]} is repeated`);
            pages.set(Number(match[1]), strings);
        }
        found.push({ block, pages });
    }
    if (found.length !== 1) fail(lock, `expected one switch on the riddle expression, found ${found.length}`);
    return found[0];
}

/** Every statement list of a node tree (the top level and each `if` branch and loop body). */
function statementLists(nodes: Node[], out: Node[][] = []): Node[][] {
    out.push(nodes);
    for (const node of nodes) {
        if (node.kind === 'if') {
            statementLists(node.then, out);
            statementLists(node.els, out);
        } else if (node.kind === 'while') {
            statementLists(node.body, out);
        }
    }
    return out;
}

/**
 * The door menu that runs `label`: `switch_int(~p_choiceN_header("A", 1, "B", 2, ..., "header")) { case 1 : @label; ... }`.
 * Returns the answer text whose case runs the label, and the `~mesbox("...")` page that the same branch shows just
 * before the menu (the page the door presents first, which tells the machine it is at the right door side).
 */
function doorMenu(lock: string, blocks: Rs2Block[], label: string): { option: string; intro: string } {
    const found: { option: string; intro: string }[] = [];
    for (const block of blocks) {
        for (const list of statementLists(parseBody(block.body))) {
            list.forEach((node, index) => {
                if (node.kind !== 'stmt') return;
                const head = /^switch_int\(~p_choice\d(?:_header)?\((.*?)\)\) \{(.*)\}(?: @[a-z0-9_]+)?$/s.exec(node.text);
                if (!head) return;
                const choices = new Map<number, string>();
                for (const match of head[1].matchAll(/"((?:[^"\\]|\\.)*)"\s*,\s*(\d+)/g)) choices.set(Number(match[2]), stringLiteral(match[1]));
                for (const match of head[2].matchAll(/case\s+(\d+)\s*:\s*@([a-z0-9_]+)\s*;/g)) {
                    if (match[2] !== label) continue;
                    const option = choices.get(Number(match[1]));
                    if (option === undefined) fail(lock, `menu case ${match[1]} runs ${label} but has no option text`);
                    const before = index > 0 ? list[index - 1] : undefined;
                    const intro = before && before.kind === 'stmt' ? /^~mesbox\("((?:[^"\\]|\\.)*)"\)$/.exec(before.text) : null;
                    if (!intro) fail(lock, `the menu that runs ${label} does not follow a mesbox`);
                    found.push({ option, intro: stringLiteral(intro[1]) });
                }
            });
        }
    }
    if (found.length !== 1) fail(lock, `expected one menu option that runs ${label}, found ${found.length}`);
    return found[0];
}

/** One whitespace-collapsed form: a page the client wraps is the same text as the raw string. */
export function normalisePage(text: string): string {
    return squash(text.replace(/\|/g, ' '));
}

/**
 * The pause button every `~mesbox` page carries. `[proc,.mesbox_page]` opens `message1`..`message5`; each of those
 * interfaces has exactly one `buttontype=pause` text, and they all read the same.
 */
function mesboxContinueLabel(content: string, scripts: { file: string; text: string }[]): string {
    const procs = scripts
        .filter(({ text }) => text.includes('[proc,.mesbox_page]'))
        .flatMap(({ file, text }) => parseRs2Blocks(file, text).filter((block) => block.kind === 'proc' && block.name === '.mesbox_page'));
    if (procs.length !== 1) fail('mesbox', `expected one [proc,.mesbox_page], found ${procs.length}`);
    const interfaces = new Set(statements(parseBody(procs[0].body)).flatMap((text) => {
        const match = /^\$interface = ([a-z0-9_]+)$/.exec(text);
        return match ? [match[1]] : [];
    }));
    if (interfaces.size === 0) fail('mesbox', '[proc,.mesbox_page] opens no interface');
    const interfaceFiles = walkContent(content, 'scripts', ['.if']);
    const labels = new Set<string>();
    for (const name of interfaces) {
        const files = interfaceFiles.filter((file) => path.basename(file) === `${name}.if`);
        if (files.length !== 1) fail('mesbox', `expected one ${name}.if, found ${files.length}`);
        const pause = parseSections(files[0], fs.readFileSync(path.join(content, files[0]), 'utf8')).filter((section) => section.props.get('buttontype')?.join() === 'pause');
        const text = pause.length === 1 ? pause[0].props.get('text') : undefined;
        if (!text || text.length !== 1 || text[0].trim() === '') fail('mesbox', `${files[0]} has no single pause button with text`);
        labels.add(text[0].trim());
    }
    if (labels.size !== 1) fail('mesbox', `the mesbox interfaces disagree on the pause label (${[...labels].join(' | ')})`);
    return [...labels][0];
}

export function extractCombinationLocks(content: string): CombinationLockFacts {
    const letters = alphabet(content);

    // Parse only the files that hold dial rows; the content tree has thousands of scripts.
    const scripts = walkContent(content, 'scripts', ['.rs2']).map((file) => ({ file, text: fs.readFileSync(path.join(content, file), 'utf8') }));
    const continueLabel = mesboxContinueLabel(content, scripts);
    const files: { file: string; blocks: Rs2Block[] }[] = [];
    for (const { file, text } of scripts) {
        if (!/\[if_button,[a-z0-9_]+:com_\d+\]\s*@[a-z0-9_]+\(\s*\d+\s*,\s*-?1\s*\)/.test(text)) continue;
        files.push({ file, blocks: parseRs2Blocks(file, text) });
    }

    // A lock interface is every interface whose dial rows are exactly four down and four up buttons on one label.
    type Group = { rows: ArrowRow[]; file: string; blocks: Rs2Block[] };
    const groups = new Map<string, Group>();
    for (const { file, blocks } of files) {
        for (const row of arrowRows(blocks)) {
            const group = groups.get(row.interfaceAlias) ?? { rows: [], file, blocks };
            if (group.file !== file) fail(row.interfaceAlias, `dial rows are in two files (${group.file}, ${file})`);
            group.rows.push(row);
            groups.set(row.interfaceAlias, group);
        }
    }
    const locks: CombinationLockFact[] = [];
    for (const [alias, group] of [...groups].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))) {
        const labels = new Set(group.rows.map((row) => row.label));
        const covered = new Set(group.rows.map((row) => `${row.dial}:${row.change}`));
        if (group.rows.length !== DIALS * 2 || labels.size !== 1 || covered.size !== DIALS * 2) continue;
        if (![...Array(DIALS).keys()].every((dial) => covered.has(`${dial + 1}:1`) && covered.has(`${dial + 1}:-1`))) continue;
        locks.push(extractOne(content, scripts, alias, group, letters, continueLabel));
    }
    if (locks.length === 0) fail('*', 'no four-dial lock interface found');
    return { locks };
}

function extractOne(content: string, scripts: { file: string; text: string }[], alias: string, group: { rows: ArrowRow[]; file: string; blocks: Rs2Block[] }, letters: string[], continueLabel: string): CombinationLockFact {
    const blocks = group.blocks;
    const dialLabel = group.rows[0].label;
    const label = blocks.filter((block) => block.kind === 'label' && block.name === dialLabel);
    if (label.length !== 1) fail(alias, `expected one label ${dialLabel}, found ${label.length}`);
    const dial = located(label[0]);

    // dial text components: `case i : if_settext(<interface>:com_N, enum(int, string, alphabet, $stage));`
    const settext = dial.nodes.find((node) => node.kind === 'stmt' && node.text.startsWith('switch_int($lock_index) {'));
    if (!settext || settext.kind !== 'stmt') fail(alias, `${dialLabel} has no switch on the dial`);
    const textComponents = new Map<number, string>();
    for (const match of settext.text.matchAll(/case\s+(\d+)\s*:\s*if_settext\(\s*([a-z0-9_]+):(com_\d+)\s*,\s*enum\(int,\s*string,\s*alphabet,\s*\$stage\)\s*\)\s*;/g)) {
        if (match[2] !== alias) fail(alias, `${dialLabel} writes ${match[2]}, not ${alias}`);
        textComponents.set(Number(match[1]), match[3]);
    }
    if (textComponents.size !== DIALS || ![...Array(DIALS).keys()].every((dial) => textComponents.has(dial + 1))) {
        fail(alias, `${dialLabel} does not set the text of exactly four dials`);
    }
    // the getter and the wheel
    const readsDial = dial.nodes.flatMap((node) => {
        if (node.kind !== 'stmt') return [];
        const match = /^def_int \$current_stage = ~([a-z0-9_]+)\(\$lock_index\)$/.exec(node.text);
        return match ? [match[1]] : [];
    });
    const wheelCalls = dial.nodes.flatMap((node) => {
        if (node.kind !== 'stmt') return [];
        const match = /^def_int \$stage = ~([a-z0-9_]+)\(\$current_stage, \$change\)$/.exec(node.text);
        return match ? [match[1]] : [];
    });
    if (readsDial.length !== 1 || wheelCalls.length !== 1) fail(alias, `${dialLabel} does not read a dial and call a wheel once`);
    const wheelProcs: Located[] = [];
    for (const { file, text } of scripts) {
        if (!text.includes(`[proc,${wheelCalls[0]}]`)) continue;
        for (const block of parseRs2Blocks(file, text)) if (block.kind === 'proc' && block.name === wheelCalls[0]) wheelProcs.push(located(block));
    }
    if (wheelProcs.length !== 1) fail(alias, `expected one proc ${wheelCalls[0]}, found ${wheelProcs.length}`);
    checkWheel(alias, wheelProcs[0], letters.length);

    // arrows: change -1 is down, +1 is up, in dial order
    const componentFor = (change: number) =>
        [...Array(DIALS).keys()].map((index) => group.rows.find((row) => row.dial === index + 1 && row.change === change)!.component);
    const arrowSet = new Set(group.rows.map((row) => row.component));

    // the confirm script: the interface's only other button row
    const confirmBlocks = blocks.filter((block) => {
        if (block.kind !== 'if_button') return false;
        const target = /^([a-z0-9_]+):(com_\d+)$/.exec(block.name);
        return !!target && target[1] === alias && !arrowSet.has(target[2]);
    });
    if (confirmBlocks.length !== 1) fail(alias, `expected one confirm button, found ${confirmBlocks.length}`);
    const confirm = located(confirmBlocks[0]);
    const confirmComponent = /^[a-z0-9_]+:(com_\d+)$/.exec(confirmBlocks[0].name)![1];

    // riddle variable and expression
    const riddleDefs = confirm.nodes.flatMap((node) => {
        if (node.kind !== 'stmt') return [];
        const match = /^def_int (\$[a-z0-9_]+) = (getbit_range\(.*\))$/.exec(node.text);
        return match && /riddle/.test(match[1]) ? [{ variable: match[1], expr: match[2] }] : [];
    });
    if (riddleDefs.length > 1) fail(alias, 'the confirm script defines two riddle variables');
    const riddle = riddleDefs[0] ?? null;

    const tuples: Tuple[] = [];
    collectTuples(confirm.nodes, readsDial[0], riddle?.variable ?? null, null, tuples);
    if (tuples.length === 0) fail(alias, 'the confirm script accepts no combination');
    if (riddle === null && tuples.length !== 1) fail(alias, 'a lock with no riddle has more than one combination');
    if (riddle !== null && tuples.some((tuple) => tuple.riddle === null)) fail(alias, 'a combination sits outside every riddle');
    if (new Set(tuples.map((tuple) => tuple.riddle)).size !== tuples.length) fail(alias, 'two combinations share a riddle');
    for (const tuple of tuples) {
        if (tuple.dials.some((value) => value < 0 || value >= letters.length)) fail(alias, 'a combination value is outside the alphabet');
    }

    // messages: the tuple branch sends the success message itself, or sets `$solved`
    let solved: string | null = null;
    let failed: string | null = null;
    const direct = tuples.map((tuple) => ({ solved: soleMessage(tuple.thenNodes), failed: soleMessage(tuple.siblings.slice(tuple.index + 1)) }));
    if (direct.every((row) => row.solved !== null)) {
        solved = direct[0].solved;
        failed = direct[0].failed;
        if (direct.some((row) => row.solved !== solved || row.failed !== failed)) fail(alias, 'combinations disagree on the messages');
    } else {
        const verdict = findIf(confirm.nodes, '$solved = ^true');
        if (!verdict) fail(alias, 'the confirm script has no success message');
        solved = soleMessage(verdict.then);
        failed = soleMessage(verdict.els);
    }
    if (solved === null || failed === null) fail(alias, 'the confirm script does not send one success and one failure message');

    // the riddle and the door menu
    const statementsInFile: { block: Rs2Block; text: string }[] = [];
    for (const block of blocks) {
        walkStatements(parseBody(block.body), (stmt) => statementsInFile.push({ block, text: stmt.text }));
    }
    let readLabel: string | null = null;
    let menu: { option: string; intro: string } | null = null;
    const answers: CombinationAnswerFact[] = [];
    if (riddle === null) {
        answers.push({ riddle: null, pages: [], dials: tuples[0].dials });
    } else {
        const switchOn = riddlePages(alias, statementsInFile, riddle.expr);
        readLabel = switchOn.block.name;
        const ids = tuples.map((tuple) => tuple.riddle!).sort((a, b) => a - b);
        if (JSON.stringify([...switchOn.pages.keys()].sort((a, b) => a - b)) !== JSON.stringify(ids)) {
            fail(alias, 'the riddle cases and the accepted combinations name different riddles');
        }
        for (const id of ids) {
            answers.push({ riddle: id, pages: switchOn.pages.get(id)!, dials: tuples.find((tuple) => tuple.riddle === id)!.dials });
        }
        // two riddles must not show the same text, or a page could not name its riddle
        const seen = new Map<string, number>();
        for (const answer of answers) {
            for (const page of answer.pages) {
                const text = normalisePage(page);
                if (text === '') fail(alias, `riddle ${answer.riddle} has an empty page`);
                if (seen.has(text) && seen.get(text) !== answer.riddle) fail(alias, `riddles ${seen.get(text)} and ${answer.riddle} show the same page`);
                seen.set(text, answer.riddle!);
            }
        }
        menu = doorMenu(alias, blocks, readLabel);
        // the read label ends by opening the lock
        const readNodes = located(blocks.find((block) => block.kind === 'label' && block.name === readLabel)!).nodes;
        const last = readNodes[readNodes.length - 1];
        // the statement scanner ends a statement at `;`, so a `switch_int { }` has no end of its own: the label call follows it
        const opener = last && last.kind === 'stmt' ? /(?:^|\s)@([a-z0-9_]+)$/.exec(last.text) : null;
        const openerBlock = opener ? blocks.find((block) => block.kind === 'label' && block.name === opener[1]) : undefined;
        if (!openerBlock || !statements(located(openerBlock).nodes).includes(`if_openmain(${alias})`)) {
            fail(alias, `${readLabel} does not end by opening ${alias}`);
        }
    }
    if (riddle === null && !blocks.some((block) => statements(parseBody(block.body)).includes(`if_openmain(${alias})`))) {
        fail(alias, `no script in ${group.file} opens ${alias}`);
    }

    // packed ids
    const wanted = [alias, ...[...textComponents.values()].map((c) => `${alias}:${c}`), ...componentIds(alias, componentFor(-1)), ...componentIds(alias, componentFor(1)), `${alias}:${confirmComponent}`];
    const ids = resolveInterfaceAliases(content, [...new Set(wanted)], 'combination_locks');
    const idOf = (name: string) => ids[name].id;
    const spans: Span[] = [confirmBlocks[0].span, label[0].span];
    return {
        interface: alias,
        interface_id: idOf(alias),
        dial_text: [...Array(DIALS).keys()].map((index) => idOf(`${alias}:${textComponents.get(index + 1)!}`)),
        dial_down: componentFor(-1).map((component) => idOf(`${alias}:${component}`)),
        dial_up: componentFor(1).map((component) => idOf(`${alias}:${component}`)),
        confirm: idOf(`${alias}:${confirmComponent}`),
        alphabet: letters,
        solved_message: solved,
        failed_message: failed,
        read_option: menu?.option ?? null,
        intro_page: menu?.intro ?? null,
        continue_label: continueLabel,
        answers,
        source: spans.map(spanRef),
    };
}

function componentIds(alias: string, components: string[]): string[] {
    return components.map((component) => `${alias}:${component}`);
}
