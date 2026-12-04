import { notImpl, runMachine } from '../../shim/_kernel.js';

export async function climbLadder(name, op, log) {
    const out = await runMachine(
        'climb-ladder',
        { name: String(name), op: String(op) },
        { log: typeof log === 'function' ? log : undefined },
    );
    if (out.kind === 'refused') throw notImpl('climbLadder', out.reason);
    return out.kind === 'done' && out.value === true;
}
