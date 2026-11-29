import fs from 'node:fs';
import path from 'node:path';
import {
    parseFreeToPlayZones,
    parseJm2ObjPlacements,
    parseMapsquarePath,
    placementMapFiles,
    worldFromMapsquare,
    zoneIndex,
} from './common.ts';

export type ObjSpawnRow = {
    obj_id: number;
    x: number;
    z: number;
    plane: number;
    count: number;
    /** The engine loads this row on a free world (`GameMap.isFreeToPlay` ignores the level). */
    free: boolean;
};

/**
 * Every `OBJ` row of every map file, in map-file then file order. `free` is
 * true when the row's zone, looked up with level 0, is in `free2play.csv`:
 * the engine's own load test (`GameMap.ts` `loadObjs` and `isFreeToPlay`).
 */
export function extractObjSpawnsFacts(content: string) {
    const free2play = path.join(content, 'maps/free2play.csv');
    if (!fs.existsSync(free2play)) throw new Error('obj_spawns: maps/free2play.csv required file missing');
    const freeZones = parseFreeToPlayZones(fs.readFileSync(free2play, 'utf8'));
    const rows: ObjSpawnRow[] = [];
    for (const map of placementMapFiles(content)) {
        const { mx, mz } = parseMapsquarePath(map);
        const text = fs.readFileSync(path.join(content, map), 'utf8');
        for (const placement of parseJm2ObjPlacements(text)) {
            const world = worldFromMapsquare(mx, mz, placement.lx, placement.lz, placement.plane);
            rows.push({
                obj_id: placement.obj_id,
                x: world.x,
                z: world.z,
                plane: world.plane,
                count: placement.count,
                free: freeZones.has(zoneIndex(world.x, world.z, 0)),
            });
        }
    }
    if (rows.length === 0) throw new Error('obj_spawns: no OBJ rows in maps');
    if (rows.length > 0xffff) throw new Error('obj_spawns: more rows than the u16 row index holds');
    return { rows };
}
