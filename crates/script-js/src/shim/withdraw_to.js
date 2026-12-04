import { runMachine } from '../../shim/_kernel.js';

// The family reads its `count` hook; none here, so Rust counts the posted backpack.
export async function withdrawTo(name, target) {
    const out = await runMachine('bank_withdraw_to', { name: String(name), target }, {});
    return out.kind === 'done' ? out.value : 0;
}
