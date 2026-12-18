import { notImpl } from '../shim/_kernel.js';

function jive(op, a, b, c) {
    const fn = globalThis.__rs2b0t_paint_jive;
    if (typeof fn !== 'function') {
        throw notImpl('levelProgress.' + op);
    }
    return fn(op, a, b, c);
}

export function xpAtLevel(level) {
    return jive('xpAtLevel', level);
}

export function levelProgress(level, xp) {
    return jive('levelProgress', level, xp);
}

export function etaHours(remaining, xpPerHour) {
    return jive('etaHours', remaining, xpPerHour);
}

export function levelRow(g, mins) {
    return jive('levelRow', g, mins);
}
