// Statement tree of one RuneScript block: `if`/`else`, `while`, `switch_*` with its cases, and plain
// statements. Unlike `gathering-rs2.ts` (a flat reader for the gathering handlers) it keeps a `switch` whole,
// so statements after a switch stay separate. Structure that does not balance is an error with `file:line`.
import { stripComment } from './gathering-content.ts';

export type Tree =
    | { kind: 'stmt'; text: string; line: number }
    | { kind: 'if'; cond: string; then: Tree[]; els: Tree[]; line: number; end: number }
    | { kind: 'while'; cond: string; body: Tree[]; line: number; end: number }
    | { kind: 'switch'; subject: string; cases: SwitchCase[]; line: number; end: number };
export type SwitchCase = { labels: string[]; body: Tree[]; line: number };

const squash = (text: string) => text.replace(/\s+/g, ' ').trim();

/** Parse the comment-stripped lines of one block body. */
export function parseTree(file: string, body: readonly { line: number; text: string }[]): Tree[] {
    let src = '';
    const lineAt: number[] = [];
    for (const { line, text } of body) {
        for (const ch of stripComment(text)) {
            src += ch;
            lineAt.push(line);
        }
        src += '\n';
        lineAt.push(line);
    }
    let i = 0;
    const lineOf = (at: number) => lineAt[Math.min(at, lineAt.length - 1)] ?? 0;
    const fail = (message: string, at = i): never => {
        throw new Error(`${file}:${lineOf(at)}: ${message}`);
    };
    const skipSpace = () => {
        while (i < src.length && /\s/.test(src[i])) i += 1;
    };
    const keyword = (name: string) => new RegExp(`^${name}\\s*\\(`).test(src.slice(i, i + name.length + 40));
    /** Consume the balanced group opening at `i`; returns the inner range. */
    const group = (open: string, close: string): [number, number] => {
        if (src[i] !== open) fail(`expected ${open}`);
        const started = i;
        let depth = 0;
        let inString = false;
        for (; i < src.length; i += 1) {
            const ch = src[i];
            if (ch === '"') inString = !inString;
            if (inString) continue;
            if (ch === open) depth += 1;
            else if (ch === close) {
                depth -= 1;
                if (depth === 0) {
                    i += 1;
                    return [started + 1, i - 1];
                }
            }
        }
        return fail(`unbalanced ${open}`, started);
    };
    const branch = (): Tree[] => {
        skipSpace();
        if (src[i] === '{') {
            const [start, stop] = group('{', '}');
            return list(start, stop, false);
        }
        const node = one(src.length);
        return node ? [node] : [];
    };
    const parseIf = (): Tree => {
        const line = lineOf(i);
        i += 2;
        skipSpace();
        const [condStart, condEnd] = group('(', ')');
        const cond = squash(src.slice(condStart, condEnd));
        const then = branch();
        let end = lineOf(i - 1);
        skipSpace();
        let els: Tree[] = [];
        if (/^else(?![A-Za-z0-9_$])/.test(src.slice(i, i + 5))) {
            i += 4;
            skipSpace();
            els = keyword('if') ? [parseIf()] : branch();
            end = lineOf(i - 1);
        }
        return { kind: 'if', cond, then, els, line, end };
    };
    const parseSwitch = (): Tree => {
        const line = lineOf(i);
        while (i < src.length && src[i] !== '(') i += 1;
        const [subjectStart, subjectEnd] = group('(', ')');
        const subject = squash(src.slice(subjectStart, subjectEnd));
        skipSpace();
        const [start, stop] = group('{', '}');
        const end = lineOf(stop);
        const resume = i;
        i = start;
        const cases: SwitchCase[] = [];
        for (skipSpace(); i < stop; skipSpace()) {
            if (!/^case(?![A-Za-z0-9_])/.test(src.slice(i, i + 5))) fail('expected case');
            const caseLine = lineOf(i);
            i += 4;
            let label = '';
            for (; i < stop; i += 1) {
                // A label ends at a `:` that does not continue an interface component name (`multi2:com_1`).
                if (src[i] === ':' && !/[A-Za-z0-9_]/.test(src[i + 1] ?? ' ')) break;
                label += src[i];
            }
            if (src[i] !== ':') fail('case label without ":"', i);
            i += 1;
            const labels = label.split(',').map((part) => part.trim()).filter(Boolean);
            if (labels.length === 0) fail('empty case label');
            cases.push({ labels, body: list(i, stop, true), line: caseLine });
        }
        i = resume;
        return { kind: 'switch', subject, cases, line, end };
    };
    const one = (end: number): Tree | null => {
        skipSpace();
        if (i >= end) return null;
        if (keyword('if')) return parseIf();
        if (keyword('while')) {
            const line = lineOf(i);
            i += 5;
            skipSpace();
            const [condStart, condEnd] = group('(', ')');
            const cond = squash(src.slice(condStart, condEnd));
            const loop = branch();
            return { kind: 'while', cond, body: loop, line, end: lineOf(i - 1) };
        }
        if (/^switch_[a-z]+\s*\(/.test(src.slice(i, i + 40))) return parseSwitch();
        const line = lineOf(i);
        const from = i;
        let depth = 0;
        let inString = false;
        for (; i < end; i += 1) {
            const ch = src[i];
            if (ch === '"') inString = !inString;
            if (inString) continue;
            if (ch === '(' || ch === '{') depth += 1;
            else if (ch === ')' || ch === '}') depth -= 1;
            else if (ch === ';' && depth === 0) break;
        }
        if (i >= end) fail('statement without ";"', from);
        const text = squash(src.slice(from, i));
        i += 1;
        return text ? { kind: 'stmt', text, line } : one(end);
    };
    /** The statements in `[start, end)`; a case body also stops before the next `case`. */
    function list(start: number, end: number, inCase: boolean): Tree[] {
        const resume = i;
        i = start;
        const nodes: Tree[] = [];
        for (;;) {
            skipSpace();
            if (i >= end) break;
            if (inCase && /^case(?![A-Za-z0-9_])/.test(src.slice(i, i + 5))) break;
            const node = one(end);
            if (!node) break;
            nodes.push(node);
        }
        const stopped = i;
        i = inCase ? stopped : resume;
        return nodes;
    }
    return list(0, src.length, false);
}

/** Split `text` at top-level `separator`s (outside parentheses and strings). */
export function splitTop(text: string, separator: string): string[] {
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
        else if (char === separator && depth === 0) {
            parts.push(text.slice(start, index));
            start = index + 1;
        }
    }
    parts.push(text.slice(start));
    return parts.map((part) => part.trim());
}
