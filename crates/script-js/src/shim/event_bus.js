// Lightweight in-isolate event bus for catalog scripts.
class EventBusImpl {
    constructor() {
        this.listeners = new Map();
    }

    off(event, cb) {
        this.listeners.get(event)?.delete(cb);
    }

    on(event, cb) {
        let set = this.listeners.get(event);
        if (!set) {
            set = new Set();
            this.listeners.set(event, set);
        }
        set.add(cb);
        return () => set.delete(cb);
    }

    emit(event, payload) {
        const set = this.listeners.get(event);
        if (!set) return;
        for (const cb of set) {
            try {
                cb(payload);
            } catch (err) {
                console.error(`[rs2b0t] '${event}' listener error`, err);
            }
        }
    }
}

export const bus = new EventBusImpl();
