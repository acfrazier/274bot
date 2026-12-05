import { notImpl, runMachine } from '../../shim/_kernel.js';
export async function executeTeleportHop(t, log) {
    const out = await runMachine('teleport-execute-hop', t || {}, { log: typeof log === 'function' ? log : undefined });
    if (out.kind === 'refused') throw notImpl('executeTeleportHop', out.reason);
    return out.kind === 'done' && out.value === true;
}
