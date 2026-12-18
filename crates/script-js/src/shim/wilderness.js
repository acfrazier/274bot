export const SPELL_MAX_WILDERNESS = 20;
export const GLORY_MAX_WILDERNESS = 30;

export function wildernessLevelAt(tile) {
    const { x, z } = tile;
    const level = tile.level ?? 0;
    return globalThis.__rs2b0t_walk_api(
        'wilderness-level-at',
        { x, z, level },
    );
}
