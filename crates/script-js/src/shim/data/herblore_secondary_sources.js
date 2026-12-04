// Source policy and item names are native, from the selected game data.
const sources = globalThis.__rs2b0t_herblore_secondary_sources;

const catalog = sources('catalog');
export const DRAGONFIRE_SHIELD = catalog.dragonfireShield;
export const SECONDARY_SOURCES = catalog.secondarySources;

export function secondarySourceByName(name) {
    return sources('byName', name);
}

export function secondarySourceById(id) {
    return sources('byId', id);
}
