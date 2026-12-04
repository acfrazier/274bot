import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { extractCampTables, extractCookPlans, extractFishingFacts, gatherCatalogFiles } from './extractors/gather-catalog.ts';
import { requireEnvPath } from './extractors/rs2b0t-literals.ts';

const engine = requireEnvPath('GAME_DATA_289_ENGINE', 'the 289 engine root');
const repoRoot = path.resolve(import.meta.dirname, '../..');
// The rs2b0t export: the generated catalog and the table shapes the Rust code relies on.
{
    const root = requireEnvPath('RS2B0T', 'the rs2b0t checkout root');
    const files = await gatherCatalogFiles(engine, root);
    for (const [file, bytes] of Object.entries(files)) {
        assert.equal(fs.readFileSync(path.join(repoRoot, 'crates/api/data/game-data', file), 'utf8'), bytes, `${file} matches the rs2b0t export (run tools/game-data/generate-gather-catalogs.ts)`);
    }
    const read = (relative: string) => fs.readFileSync(path.join(root, relative), 'utf8');
    const tables = await extractCampTables(engine, {
        woodcutting: read('src/bot/data/woodcuttingLocations.ts'), mining: read('src/bot/data/miningLocations.ts'), fishing: read('src/bot/data/fishingLocations.ts'),
    });
    assert.deepEqual([tables.woodcutting.length, tables.mining.length, tables.fishing.length], [14, 24, 9]);
    const miningNames = tables.mining.map((row) => row.name);
    assert.deepEqual(miningNames, [...miningNames].sort((a, b) => a.localeCompare(b)), 'mining camps are in localeCompare name order');
    assert.equal(tables.mining.find((row) => row.name === 'Dwarven Mine')?.recommendedCombat, 65);
    assert.deepEqual(tables.fishing.find((row) => row.name === 'Shilo Village')?.keys.includes('boothName'), false);
    const fishing = await extractFishingFacts(engine, { fishingMethods: read('src/bot/data/fishingMethods.ts'), toolAcquire: read('src/bot/api/acquisition/ToolAcquire.ts') });
    assert.equal(fishing.methods.length, 9);
    assert.deepEqual(fishing.whirlpoolIds, [403, 404, 405, 406]);
    assert.equal(fishing.shopCosts.length, 8);
    const plans = await extractCookPlans(engine, read('src/bot/data/cookingRanges.ts'));
    assert.deepEqual(plans.plans.map((plan) => plan.camp), ['Catherby', 'Seers (fly fishing)', 'Fishing Guild', 'Barbarian Village', 'Draynor Village']);
    assert.equal(plans.plans[0].pier, plans.plans[0].bank, 'Catherby pier and bank are the one CATHERBY_RANGE');
    assert.notEqual(plans.plans[4].pier, plans.plans[4].bank, 'Draynor pier and bank are two objects with equal values');
}
