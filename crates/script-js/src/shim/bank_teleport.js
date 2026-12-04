// BankTeleport: Rust builds the spell spec from the selected content, decides `unlocked`
// and owns the stock, cast and depart machines. The shim only forwards.
import { notImpl, proxy, runMachine } from '../../shim/_kernel.js';
import { Sustain } from '../sustain/Sustain.js';

const bankTeleport = globalThis.__rs2b0t_bank_teleport;

export const BANK_TELEPORT_OPTIONS = bankTeleport(0);
export const bankTeleportSpec = (name) => bankTeleport(1, name);
export const bankTeleportSupplies = (name) => bankTeleport(2, name);

export const BankTeleport = proxy('BankTeleport', {
    unlocked(name) {
        return bankTeleport(3, name);
    },
    // Rust decides upstream's early returns and closes the bank; a spell the pack could cast
    // needs a route limited to teleport ids, which the host router lacks, so it is refused.
    async depart(to, keep, zones, log) {
        const out = await runMachine('bank-teleport-depart', { to, keep });
        if (out.kind === 'refused') throw notImpl('BankTeleport.depart', out.reason);
        return out.kind === 'done' && out.value === true;
    },
    async stock(name) {
        const out = await runMachine('bank-teleport-stock', { name });
        if (out.kind === 'refused') throw notImpl('BankTeleport.stock', out.reason);
    },
    async cast(name, log, leaveDeepWilderness = false) {
        const out = await runMachine(
            'bank-teleport-cast',
            { name, leaveDeepWilderness: !!leaveDeepWilderness },
            { log: typeof log === 'function' ? log : undefined, sustain: () => Sustain.run() },
        );
        if (out.kind === 'refused') throw notImpl('BankTeleport.cast', out.reason);
        return out.kind === 'done' && out.value === true;
    },
});
