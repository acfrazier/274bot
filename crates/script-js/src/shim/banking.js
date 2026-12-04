// Rust owns opening precedence, reachable selection and the bank-trip
// continuation. JavaScript only maps the catalog names and await plumbing.
import Tile from '../../geometry/Tile.js';
import { notImpl, runMachine } from '../../shim/_kernel.js';
import { Bank } from './Bank.js';

export const NEARBY_BANK_RADIUS = globalThis.__rs2b0t_resolve_bank_open_route('nearbyRadius');

// Rust owns the published list and predicate. These are thin mappings so
// catalog callers keep their names and optional observed object id.
export const COMMON_BANK_LOOT = Object.freeze(
    (globalThis.__rs2b0t_host?.content?.common_bank_loot || []).slice(),
);

export const RANDOM_EVENT_CASKET_ID =
    globalThis.__rs2b0t_selected_facts('random-event-casket');

export function matchesCommonBankLoot(name, id = -1) {
    return globalThis.__rs2b0t_matches_common_bank_loot(
        String(name ?? ''),
        Number.isSafeInteger(id) ? id : -1,
    );
}

export function isDisposableGatherJunk(name, id = -1) {
    return globalThis.__rs2b0t_is_disposable_gather_junk(
        String(name ?? ''),
        Number.isSafeInteger(id) ? id : -1,
    );
}

export function shouldBankNow(strategy, state) {
    return globalThis.__rs2b0t_should_bank_now(
        strategy,
        {
            lootCount: Number(state.lootCount),
            itemsThreshold: Number(state.itemsThreshold),
            minutesSinceLastBank: Number(state.minutesSinceLastBank),
            minutesThreshold: Number(state.minutesThreshold),
        },
    );
}

export function depositMatcher(own, includeCommon) {
    return globalThis.__rs2b0t_deposit_matcher(own, includeCommon, matchesCommonBankLoot);
}

export function depositAllExcept(keep) {
    return globalThis.__rs2b0t_deposit_all_except(keep);
}

export const PERIODIC_BANK_SETTINGS = globalThis.__rs2b0t_periodic_bank_settings();

export function parseBankStrategy(label) {
    return globalThis.__rs2b0t_periodic_bank_rules('parseBankStrategy', label);
}

// Rust picks the destination's banker conversation over its object
// access (or the caller's fallback booth) and runs that one opener.
export async function openBankAccess(dest, fallback, log) {
    const object = (a) =>
        a
            ? {
                  name: String(a.name ?? 'Bank booth'),
                  op: String(a.op ?? 'Use-quickly'),
                  open_first: a.openFirst
                      ? { name: String(a.openFirst.name), op: String(a.openFirst.op) }
                      : null,
              }
            : null;
    const npc = dest?.npcAccess;
    const out = await runMachine(
        'bank_open_access',
        {
            access: object(dest?.access),
            npc_access: npc
                ? { name: String(npc.name), op: String(npc.op), choose: String(npc.choose ?? '') }
                : null,
            fallback: object(fallback),
        },
        { log: typeof log === 'function' ? log : undefined },
    );
    return out.kind === 'done' && out.value === true;
}

export async function openNearestBank(bot, status) {
    const out = await runMachine('open-nearest-bank', { status }, {
        status: message => bot.setStatus(message),
        log: message => bot.log(message),
        accessLog: message => bot.log(`  ${message}`),
    });
    return globalThis.__rs2b0t_bank_materialize(out.kind === 'done' ? out.value : null, Tile);
}

export async function waitBankReady(log) {
    await Bank.waitReady(undefined, log);
    return Bank.isOpen();
}

export const Banking = new Proxy(
    {
        async open(opts = {}) {
            opts = opts || {};
            const out = await runMachine('banking_open', {
                stand: opts.stand ?? null,
                destination: opts.destination ?? null,
                boothName: opts.boothName,
                boothOp: opts.boothOp,
                preferNearby: opts.preferNearby,
                nearbyRadius: opts.nearbyRadius,
                obstacles: opts.obstacles ?? [],
            }, { log: opts.log });
            return out.kind === 'done' && out.value === true;
        },

        // Rust runs the frozen open → deposit → afterDeposit → return trip.
        async bankNearest(opts = {}) {
            opts = opts || {};
            const deposit = opts.deposit;
            const out = await runMachine(
                'bank_nearest',
                {
                    destination: opts.destination ?? null,
                    booth_name: opts.boothName,
                    booth_op: opts.boothOp,
                    return_to: opts.returnTo ?? null,
                    deposit_all: !!deposit && typeof deposit !== 'function',
                    common_junk: !!(opts.commonJunk ?? true),
                },
                {
                    deposit: typeof deposit === 'function' ? deposit : undefined,
                    afterDeposit: opts.afterDeposit,
                    log: opts.log,
                },
            );
            return out.kind === 'done' && out.value === true;
        },
    },
    {
        get(target, prop) {
            if (typeof prop === 'symbol') return target[prop];
            if (prop in target) return target[prop];
            throw notImpl('Banking.' + String(prop));
        },
    },
);
// Rust opens, deposits every unkept row, closes and verifies the pack.
export async function purgePackAtBank(opts) {
    const out = await runMachine(
        'bank_task',
        {
            kind: 'purge',
            keep: Array.from(opts.keep, (name) => String(name)),
            stand: opts.stand ?? null,
            destination: opts.destination ?? null,
            preferNearby: opts.preferNearby,
            boothName: opts.boothName,
            boothOp: opts.boothOp,
            obstacles: opts.obstacles ?? [],
        },
        { log: typeof opts.log === 'function' ? opts.log : undefined },
    );
    return out.kind === 'done' && out.value === true;
}

// `need` is a held target. Rust reads the held and banked coins itself.
export async function withdrawCoins(need, opts) {
    const out = await runMachine(
        'bank_task',
        {
            kind: 'coins',
            need: Number(need),
            coin_name: opts.coinName === undefined ? null : String(opts.coinName),
        },
        { log: typeof opts.log === 'function' ? opts.log : undefined },
    );
    return out.kind === 'done' && out.value === true;
}

// One observed game tick in the accepted session (fixed; no randomness).
export async function bankPace(log) {
    log?.('bank: pause 1t');
    await runMachine('bank_task', { kind: 'pace' }, {});
}
export function resolveBankOpenRoute(input) {
    return globalThis.__rs2b0t_resolve_bank_open_route(input);
}
