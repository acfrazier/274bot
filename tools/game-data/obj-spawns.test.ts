import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { parseFreeToPlayZones, parseJm2ObjPlacements, zoneIndex } from './extractors/common.ts';
import { extractObjSpawnsFacts } from './extractors/obj-spawns.ts';

// An OBJ row is `plane lx lz: obj_id count`, and only the OBJ section is read.
assert.deepEqual(
    parseJm2ObjPlacements('==== NPC ====\n0 1 2: 5\n==== OBJ ====\n0 24 2: 946 1\n2 29 15: 1265 3\n==== LOC ====\n0 47 62: 2662 10 1\n'),
    [
        { plane: 0, lx: 24, lz: 2, obj_id: 946, count: 1 },
        { plane: 2, lx: 29, lz: 15, obj_id: 1265, count: 3 },
    ],
);
assert.deepEqual(parseJm2ObjPlacements('==== OBJ ====\n'), []);
assert.throws(() => parseJm2ObjPlacements('==== OBJ ====\n0 10 20: 669\n'), /missing obj id or count/);
assert.throws(() => parseJm2ObjPlacements('==== OBJ ====\n0 10 20: 669 1 1\n'), /extra tokens/);
assert.throws(() => parseJm2ObjPlacements('==== OBJ ====\n0 10 20: 669 0\n'), /count out of range/);
assert.throws(() => parseJm2ObjPlacements('==== OBJ ====\n0 10 20: 669 256\n'), /count out of range/);
assert.throws(() => parseJm2ObjPlacements('==== OBJ ====\n4 10 20: 669 1\n'), /plane out of range/);
assert.throws(() => parseJm2ObjPlacements('==== OBJ ====\n0 64 20: 669 1\n'), /local coords out of range/);
assert.throws(() => parseJm2ObjPlacements('==== OBJ ====\n0 10 20 669 1\n'), /malformed row/);

// The free-to-play set is read as the engine reads it, and the lookup ignores the level.
const zones = parseFreeToPlayZones('// surface map\n0_50_50_24_0\n1_50_50_32_0\r\n\n');
assert.equal(zones.size, 2);
assert.ok(zones.has(zoneIndex(3224, 3200, 0)));
assert.ok(!zones.has(zoneIndex(3232, 3200, 0)), 'a level-1 zone is not a level-0 zone');
assert.throws(() => parseFreeToPlayZones('0_50_50_25_0\n'), /not zone-aligned/);
assert.throws(() => parseFreeToPlayZones('0_50_50_24\n'), /malformed row/);

// The extractor writes map-file order and sets `free` from the level-0 zone.
const content = fs.mkdtempSync(path.join(os.tmpdir(), 'obj-spawns-'));
try {
    fs.mkdirSync(path.join(content, 'maps'));
    fs.writeFileSync(path.join(content, 'maps/free2play.csv'), '// free\n0_50_50_24_0\n');
    fs.writeFileSync(path.join(content, 'maps/m50_50.jm2'), '==== OBJ ====\n0 24 2: 946 1\n2 29 5: 1265 1\n0 40 2: 946 1\n');
    fs.writeFileSync(path.join(content, 'maps/m49_50.jm2'), '==== OBJ ====\n0 3 4: 1511 1\n');
    const { rows } = extractObjSpawnsFacts(content);
    assert.deepEqual(rows, [
        { obj_id: 1511, x: 3139, z: 3204, plane: 0, count: 1, free: false },
        { obj_id: 946, x: 3224, z: 3202, plane: 0, count: 1, free: true },
        { obj_id: 1265, x: 3229, z: 3205, plane: 2, count: 1, free: true },
        { obj_id: 946, x: 3240, z: 3202, plane: 0, count: 1, free: false },
    ]);
    fs.rmSync(path.join(content, 'maps/free2play.csv'));
    assert.throws(() => extractObjSpawnsFacts(content), /free2play\.csv required file missing/);
    fs.writeFileSync(path.join(content, 'maps/free2play.csv'), '');
    fs.writeFileSync(path.join(content, 'maps/m50_50.jm2'), '==== NPC ====\n0 1 2: 5\n');
    fs.writeFileSync(path.join(content, 'maps/m49_50.jm2'), '');
    assert.throws(() => extractObjSpawnsFacts(content), /no OBJ rows in maps/);
} finally {
    fs.rmSync(content, { recursive: true, force: true });
}
