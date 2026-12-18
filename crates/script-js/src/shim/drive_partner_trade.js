import { notImpl, runMachine } from '../../shim/_kernel.js';

const CALLBACKS = [
    'productNamesToOffer',
    'inventoryMetric',
    'myOfferReady',
    'theirProductMatch',
    'setStatus',
    'log',
    'onMissingPartner',
    'receiverCanAccept',
    'onComplete',
    'onDecline',
    'baseline',
];

function hooks(opts) {
    const h = {};
    for (const name of CALLBACKS) {
        if (opts[name] != null) h[name] = (...args) => opts[name](...args);
    }
    if (h.inventoryMetric) h.inventoryMetric = () => String(Number(opts.inventoryMetric()));
    if (h.baseline) {
        h.baseline = () => {
            const v = opts.baseline();
            return v == null ? null : String(Number(v));
        };
    }
    if (h.onComplete) h.onComplete = (d) => opts.onComplete(Number(d));
    return h;
}

export async function driveActivePartnerTrade(opts) {
    const out = await runMachine(
        'partner-trade',
        {
            role: opts.role ?? null,
            partners: opts.partners ?? null,
            verifyGiverPartner: !!opts.verifyGiverPartner,
            labels: opts.labels ?? null,
        },
        hooks(opts),
    );
    if (out.kind === 'refused') throw notImpl('driveActivePartnerTrade', out.reason);
}

export function tradeScreenState() {
    return globalThis.__rs2b0t_partner_trade('tradeScreenState');
}

export function stableClosedPoll(minMs = 600, nowFn) {
    const poll = globalThis.__rs2b0t_partner_trade('stableClosedPoll', minMs, nowFn);
    return poll;
}
