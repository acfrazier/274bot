// Lazy index views over ITEM_DB so isolate startup does not materialize ITEM_DB.
import { ITEM_DB } from './itemdb.js';

let built = null;

function ensure() {
    if (built) return built;
    const byId = new Map();
    const byObj = new Map();
    const byName = new Map();
    for (const item of ITEM_DB) {
        byId.set(item.id, item);
        byObj.set(item.obj, item);
        const name = item.name.toLowerCase();
        const matches = byName.get(name);
        if (matches) matches.push(item);
        else byName.set(name, [item]);
    }
    built = { byId, byObj, byName };
    return built;
}

function lazyMap(pick) {
    return new Proxy(new Map(), {
        get(_target, prop) {
            const map = pick(ensure());
            const value = Reflect.get(map, prop, map);
            return typeof value === 'function' ? value.bind(map) : value;
        },
        has(_target, prop) {
            return Reflect.has(pick(ensure()), prop);
        },
        ownKeys() {
            return Reflect.ownKeys(pick(ensure()));
        },
    });
}

export const ITEMS_BY_ID = lazyMap(b => b.byId);
export const ITEMS_BY_OBJ = lazyMap(b => b.byObj);
export const ITEMS_BY_NAME = lazyMap(b => b.byName);
