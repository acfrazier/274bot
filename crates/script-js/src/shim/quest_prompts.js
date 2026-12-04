// crossTeleportDoor: one `cross-teleport-door` machine await. Rust owns the
// crossing (stray box, stand walk, door lookup, click or key, prompt drive,
// far-side proof) and every wait. It calls back the script's own `isFar`,
// `log` and `sustain`; `saidSince` only reads the native GameMessages history
// against the mark Rust took before the click. The other exports of the quest
// prompt module are not served, so an importer of them fails closed.
import { notImpl, runMachine } from '../../../../shim/_kernel.js';
import { GameMessages } from '../../../chatbox/gameMessages.js';
import { Sustain } from '../../../sustain/Sustain.js';

export async function crossTeleportDoor(door) {
    const { id, stand, isFar, log } = door;
    const out = await runMachine(
        'cross-teleport-door',
        {
            id,
            stand: { x: stand.x, z: stand.z, level: stand.level ?? 0 },
            prefer: Array.from(door.prefer ?? [], String),
            ...(door.name != null ? { name: door.name } : {}),
            ...(door.op != null ? { op: door.op } : {}),
            ...(door.useItem !== undefined ? { useItem: door.useItem } : {}),
            ...(door.standRadius != null ? { standRadius: door.standRadius } : {}),
        },
        {
            isFar: () => isFar(),
            log: (message) => log(message),
            sustain: () => Sustain.run(),
            saidSince: (mark) => GameMessages.since(mark).length > 0,
        },
    );
    if (out.kind === 'refused') throw notImpl('crossTeleportDoor', out.reason);
    return out.kind === 'done' && out.value === true;
}
