// flaxPocket: Rust owns the pocket flood, the posted flax lookup and the
// carve machine; flaxAt runs the served Locs query natively.
import { notImpl, runMachine } from '../../shim/_kernel.js';
import { Locs } from '../locs/Locs.js';

const flaxPocket = globalThis.__rs2b0t_flax_pocket;

export const { POCKET_CAP, CARVE_DROP } = flaxPocket(0);

export function flaxAt(name, op, x, z, level) {
    return flaxPocket(1, name, op, x, z, level, Locs);
}

export function findFlaxBoundary(flaxAtTile) {
    return flaxPocket(2, flaxAtTile);
}

export function flaxBlocksExit(name, op) {
    return flaxPocket(3, name, op);
}

export async function carveFlaxPocket(options) {
    const { name, op, gate, timing, log } = options;
    const out = await runMachine(
        'carve-flax-pocket',
        {
            name: String(name),
            op: String(op),
            gate: { x: gate.x, z: gate.z, level: gate.level ?? 0 },
            timing,
        },
        { log },
    );
    if (out.kind === 'refused') throw notImpl('carveFlaxPocket', out.reason);
}
