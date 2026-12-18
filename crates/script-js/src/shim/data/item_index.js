import { ITEM_DB } from './itemdb.js';
let built = null;
const ensure = () => {
    if (built) return built;
    const byId = new Map(), byObj = new Map(), byName = new Map();
    for (const i of ITEM_DB) {
        byId.set(i.id, i); byObj.set(i.obj, i);
        const k = i.name.toLowerCase(), a = byName.get(k);
        if (a) a.push(i); else byName.set(k, [i]);
    }
    return (built = { byId, byObj, byName });
};
const lazy = pick => new Proxy(new Map(), {
    get(_t, p) { const m = pick(ensure()), v = Reflect.get(m, p, m); return typeof v === 'function' ? v.bind(m) : v; },
    has(_t, p) { return Reflect.has(pick(ensure()), p); },
    ownKeys() { return Reflect.ownKeys(pick(ensure())); },
});
export const ITEMS_BY_ID = lazy(b => b.byId), ITEMS_BY_OBJ = lazy(b => b.byObj), ITEMS_BY_NAME = lazy(b => b.byName);
