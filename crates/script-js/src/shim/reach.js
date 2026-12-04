import { notImpl, proxy, runMachine } from '../../shim/_kernel.js';
import { GameMessages } from '../chatbox/gameMessages.js';
import { Sustain } from '../sustain/Sustain.js';

function optionalOpenMs(openMs) {
    return typeof openMs === 'number' && Number.isFinite(openMs) && openMs >= 0
        ? Math.floor(openMs)
        : undefined;
}

export async function findSceneTarget(read, maxTicks = 2) {
    // Preserve the caller's object and its methods. The machine only needs
    // the presence bit to decide when to re-query.
    let target;
    await runMachine('find-scene-target', { max_ticks: maxTicks }, {
        read: () => (target = read()) != null,
    });
    return target;
}

export const Reach = proxy('Reach', {
    // One `reach-entity-op` await. `interact` is the frozen attempt's
    // `find()` then `interact(op)`; `target` is `find()?.tile()`.
    async entityOp(opts) {
        const out = await runMachine(
            'reach-entity-op',
            {
                expectMs: opts.expectMs ?? 5000,
                what: String(opts.what ?? opts.op),
                openWhenUnreachable: opts.openWhenUnreachable ?? false,
            },
            {
                expect: () => opts.expect(),
                interact: () => {
                    const entity = opts.find();
                    return entity ? entity.interact(opts.op) : false;
                },
                target: () => {
                    const t = opts.find()?.tile();
                    return t ? { x: t.x, z: t.z, level: t.level ?? 0 } : null;
                },
                log: opts.log,
            },
        );
        if (out.kind === 'refused') throw notImpl('Reach.entityOp', out.reason);
        return out.kind === 'done' ? out.value : 'retry';
    },
    async npcDialog(opts) {
        const near = opts && opts.near ? opts.near : {};
        const openMs = optionalOpenMs(opts && opts.openMs);
        const out = await runMachine(
            'reach-npc-dialog',
            {
                name: String(opts && opts.name != null ? opts.name : ''),
                near: { x: near.x, z: near.z, level: near.level ?? 0 },
                ...(openMs !== undefined ? { openMs } : {}),
            },
            {
                log: opts && typeof opts.log === 'function' ? opts.log : undefined,
                sustain: () => Sustain.run(),
            },
        );
        if (out.kind === 'refused') throw notImpl('Reach.npcDialog', out.reason);
        return out.kind === 'done' ? out.value : 'retry';
    },
    // One `reach-loc-op` await: Rust owns the find, the close-in and
    // stand walks, the click and the door rounds. `refused(mark)` wraps
    // the caller's own pattern, so the RegExp never leaves JS.
    async locOp(opts) {
        const near = opts && opts.near ? opts.near : {};
        // Frozen `delayUntil` arms a bound only for `expectMs > 0`; Rust
        // reads 0 as no bound, so a non-finite window becomes 0.
        const expectMs = Number(opts && opts.expectMs != null ? opts.expectMs : 12_000);
        const out = await runMachine(
            'reach-loc-op',
            {
                name: String(opts && opts.name != null ? opts.name : ''),
                op: String(opts && opts.op != null ? opts.op : ''),
                near: { x: near.x, z: near.z, level: near.level ?? 0 },
                ...(opts && typeof opts.within === 'number' ? { within: opts.within } : {}),
                ...(opts && typeof opts.id === 'number' ? { id: Math.floor(opts.id) } : {}),
                expectMs: Number.isFinite(expectMs) ? expectMs : 0,
            },
            {
                expect: () => opts.expect(),
                ...(opts && opts.refused !== undefined
                    ? { refused: (mark) => GameMessages.sawSince(mark, opts.refused) }
                    : {}),
                log: opts && typeof opts.log === 'function' ? opts.log : undefined,
                sustain: () => Sustain.run(),
            },
        );
        if (out.kind === 'refused') throw notImpl('Reach.locOp', out.reason);
        return out.kind === 'done' ? out.value : 'retry';
    },
});
