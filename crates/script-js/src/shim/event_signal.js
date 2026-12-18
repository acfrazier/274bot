import { notImpl } from '../../shim/_kernel.js';
const host = () => globalThis.__rs2b0t_host || {};

export const EventSignal = new Proxy(
    {
        pending() {
            const h = host();
            if (h.hold === true || h.ours === true) return true;
            const callback = globalThis.__rs2b0t_event_interrupt;
            return typeof callback === 'function' && callback() === true;
        },
        setInterrupt(callback) {
            if (callback !== null && callback !== undefined && typeof callback !== 'function') {
                throw new TypeError('EventSignal.setInterrupt requires a function or null');
            }
            globalThis.__rs2b0t_event_interrupt = callback || null;
        },
    },
    {
        get(target, prop) {
            if (typeof prop === 'symbol') return target[prop];
            if (prop in target) return target[prop];
            throw notImpl('EventSignal.' + String(prop));
        },
    },
);
