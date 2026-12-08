import fs from 'node:fs';
import path from 'node:path';
import { parsePack, parseMapsquarePath, parseJm2LinkBelow, parseJm2NpcPlacements, worldFromMapsquare, placementMapFiles } from './common.ts';
import { parseInvStockSections } from './shop-stock.ts';
import { parseSections, walkContent } from './gathering-content.ts';
import type { CatalogBank } from './bank-catalog.ts';

/**
 * The gather catalog, derived entirely from the selected content tree — no
 * foreign source, no committed coordinates, item ids or prices. The schema-2
 * facts:
 *
 *  - `fishing_shop_costs`: display name -> price for the fishing gear and bait
 *    (never raw fish) union of the two fishing-shop inventories (Gerrant's
 *    `fishingshop` and Harry's `fishingshop2`), priced from the content item
 *    database.
 *  - `gerrant_only_fishing`: sorted lowercase names stocked by Gerrant but not
 *    by Harry.
 *  - `whirlpool_ids`: sorted npc ids whose pack alias is a `macro_whirlpool_*`
 *    whirlpool.
 *  - `gerrant` / `harry`: the two fishing vendors. `keeper` is the content NPC
 *    config display name; `stand` is the keeper's single NPC spawn placement
 *    tile in the selected `.jm2` maps; `bank_stand` is the content-derived
 *    bank catalog tile of the bank the vendor restocks at (Draynor for
 *    Gerrant, Catherby for Harry).
 *
 * The keeper-to-inventory join is the `param=owned_shop,<inv>` row of the
 * `gerrant` / `harry` NPC configs; the stock rows are `stockN=<alias>,<base>,
 * <rate>` in the matching `.inv`; prices and display names come from the item
 * database the generator already builds.
 */

/** A world tile as the catalog JSON and `crates/api`'s `WorldTile` spell it. */
type CatalogTile = { x: number; z: number; level: number };

/** One fishing vendor: the keeper, the trade stand and the restock bank stand. */
export type FishingVendorFact = {
    keeper: string;
    stand: CatalogTile;
    bank_stand: CatalogTile;
};

export type GatherCatalogFacts = {
    fishing_shop_costs: Record<string, number>;
    gerrant_only_fishing: string[];
    whirlpool_ids: number[];
    gerrant: FishingVendorFact;
    harry: FishingVendorFact;
};

/** The item-database fields this catalog reads (structurally `SelectedItemRow`). */
type ItemRow = { alias: string | null; name: string | null; cost: number };

/** The two fishing-shop keepers, by their stable NPC config alias. */
const FISHING_KEEPERS = ['gerrant', 'harry'] as const;

/** The bank each fishing vendor restocks at, by content-derived bank display name. */
const VENDOR_BANKS: Readonly<Record<(typeof FISHING_KEEPERS)[number], string>> = {
    gerrant: 'Draynor',
    harry: 'Catherby',
};

/** A fishing-keeper NPC config: its owned inventory and content display name. */
type KeeperConfig = { inv: string; name: string };

/**
 * The fishing-keeper NPC configs with an `owned_shop` row, as config alias to
 * inventory and display name. A second definition of one keeper with different
 * content refuses generation.
 */
function keeperConfigs(content: string): Map<string, KeeperConfig> {
    const keepers = new Map<string, KeeperConfig>();
    for (const file of walkContent(content, 'scripts', ['.npc'])) {
        for (const section of parseSections(file, fs.readFileSync(path.join(content, file), 'utf8'))) {
            if (!(FISHING_KEEPERS as readonly string[]).includes(section.name)) continue;
            const inv = section.params.get('owned_shop')?.[0];
            if (inv === undefined) continue;
            const name = section.props.get('name')?.[0];
            if (name === undefined || name === '') {
                throw new Error(`gather catalog: ${section.name} keeper config has no display name`);
            }
            const seen = keepers.get(section.name);
            if (seen !== undefined && (seen.inv !== inv || seen.name !== name)) {
                throw new Error(`gather catalog: ${section.name} keeper config defined twice with different content`);
            }
            keepers.set(section.name, { inv, name });
        }
    }
    return keepers;
}

/** Every `.inv` section with stock rows across the content tree, merged by inv name. */
function invStock(content: string): Map<string, { restock: boolean; stock: string[] }> {
    const invs = new Map<string, { restock: boolean; stock: string[] }>();
    for (const file of walkContent(content, 'scripts', ['.inv'])) {
        for (const [inv, stock] of parseInvStockSections(fs.readFileSync(path.join(content, file), 'utf8'))) {
            const seen = invs.get(inv);
            if (seen !== undefined && JSON.stringify(seen) !== JSON.stringify(stock)) {
                throw new Error(`gather catalog: ${inv} defined twice with different stock`);
            }
            invs.set(inv, stock);
        }
    }
    return invs;
}

/** The stocked item aliases of one inventory, in stock order. */
function stockAliases(inv: string, stock: { stock: string[] }): string[] {
    return stock.stock.map((line) => {
        const parts = line.slice(line.indexOf('=') + 1).split(',');
        if (parts.length < 3) throw new Error(`gather catalog: ${inv} bad stock line ${line}`);
        return parts[0];
    });
}

/** Raw fish are not shop gear: the two shops sell gear and bait only. */
function isRawFish(name: string): boolean {
    return name.toLowerCase().startsWith('raw ');
}

/**
 * The single NPC spawn placement tile of one keeper, with the same LINK_BELOW
 * plane adjustment the bank catalog applies to loc placements. Zero or several
 * placements are ambiguous and refuse generation.
 */
function keeperStand(content: string, npcIds: ReadonlyMap<string, number>, alias: string): CatalogTile {
    const npcId = npcIds.get(alias);
    if (npcId === undefined) throw new Error(`gather catalog: npc.pack has no ${alias} entry`);
    const tiles: CatalogTile[] = [];
    for (const map of placementMapFiles(content)) {
        const { mx, mz } = parseMapsquarePath(map);
        const text = fs.readFileSync(path.join(content, map), 'utf8');
        const linkBelow = parseJm2LinkBelow(text);
        for (const placement of parseJm2NpcPlacements(text)) {
            if (placement.npc_id !== npcId) continue;
            const level = linkBelow.has(`${placement.lx},${placement.lz}`) ? placement.plane - 1 : placement.plane;
            if (level < 0) continue;
            const { x, z } = worldFromMapsquare(mx, mz, placement.lx, placement.lz, level);
            tiles.push({ x, z, level });
        }
    }
    if (tiles.length !== 1) {
        throw new Error(`gather catalog: ${alias} has ${tiles.length} spawn placements, expected exactly 1`);
    }
    return tiles[0];
}

/** The catalog tile of one content-derived bank, by display name. */
function bankStandTile(bankCatalog: readonly CatalogBank[], name: string, keeper: string): CatalogTile {
    const bank = bankCatalog.find((row) => row.name === name);
    if (bank === undefined) throw new Error(`gather catalog: no ${name} bank for ${keeper}'s bank stand`);
    return { x: bank.tile.x, z: bank.tile.z, level: bank.tile.level };
}

export function extractGatherCatalogFacts(
    content: string,
    items: readonly ItemRow[],
    bankCatalog: readonly CatalogBank[],
): GatherCatalogFacts {
    // Item database: alias -> display name + price. Every stocked alias must resolve.
    const byAlias = new Map<string, { name: string; cost: number }>();
    for (const item of items) {
        if (item.alias === null || item.name === null || item.name === '') continue;
        byAlias.set(item.alias, { name: item.name, cost: item.cost });
    }
    const resolve = (alias: string, inv: string) => {
        const item = byAlias.get(alias);
        if (item === undefined) throw new Error(`gather catalog: ${inv} stock names unknown item ${alias}`);
        return item;
    };

    // Keeper -> owned fishing inventory and display name, from the content NPC configs.
    const keepers = keeperConfigs(content);
    const gerrant = keepers.get('gerrant');
    const harry = keepers.get('harry');
    if (gerrant === undefined || harry === undefined) {
        throw new Error('gather catalog: missing owned_shop for a fishing keeper');
    }
    if (gerrant.inv === harry.inv) throw new Error('gather catalog: Gerrant and Harry share one inventory');

    const invs = invStock(content);
    const gerrantStock = invs.get(gerrant.inv);
    const harryStock = invs.get(harry.inv);
    if (gerrantStock === undefined) throw new Error(`gather catalog: ${gerrant.inv} has no stock rows`);
    if (harryStock === undefined) throw new Error(`gather catalog: ${harry.inv} has no stock rows`);

    const gerrantAliases = stockAliases(gerrant.inv, gerrantStock);
    const harryAliases = new Set(stockAliases(harry.inv, harryStock));

    // Union of both shops: gear and bait only (raw fish are caught, not sold
    // as shop stock), display name -> price (fail closed on any duplicate
    // name with a different price).
    const fishingShopCosts = new Map<string, number>();
    for (const alias of [...gerrantAliases, ...harryAliases]) {
        const { name, cost } = resolve(alias, gerrant.inv);
        if (isRawFish(name)) continue;
        const seen = fishingShopCosts.get(name);
        if (seen !== undefined && seen !== cost) {
            throw new Error(`gather catalog: ${name} priced ${seen} and ${cost}`);
        }
        fishingShopCosts.set(name, cost);
    }

    // Gerrant-only: gear stocked by Gerrant, absent from Harry, sorted lowercase
    // display names.
    const gerrantOnly = new Set<string>();
    for (const alias of gerrantAliases) {
        if (harryAliases.has(alias)) continue;
        const { name } = resolve(alias, gerrant.inv);
        if (isRawFish(name)) continue;
        gerrantOnly.add(name.toLowerCase());
    }

    // Whirlpools: npc pack ids whose alias is a macro_whirlpool_* whirlpool;
    // the same pack resolves the two keeper npc ids for their spawn stands.
    const npcIds = parsePack(fs.readFileSync(path.join(content, 'pack/npc.pack'), 'utf8'));
    const whirlpoolIds: number[] = [];
    for (const [alias, id] of npcIds) {
        if (/^macro_whirlpool_/.test(alias)) whirlpoolIds.push(id);
    }
    whirlpoolIds.sort((a, b) => a - b);

    // The two vendors: keeper display name from the NPC config, the spawn
    // stand from the selected maps, and the restock bank from the content-
    // derived bank catalog.
    const vendor = (alias: (typeof FISHING_KEEPERS)[number], keeper: KeeperConfig): FishingVendorFact => ({
        keeper: keeper.name,
        stand: keeperStand(content, npcIds, alias),
        bank_stand: bankStandTile(bankCatalog, VENDOR_BANKS[alias], keeper.name),
    });

    const costs: Record<string, number> = {};
    for (const name of [...fishingShopCosts.keys()].sort()) costs[name] = fishingShopCosts.get(name)!;
    return {
        fishing_shop_costs: costs,
        gerrant_only_fishing: [...gerrantOnly].sort(),
        whirlpool_ids: whirlpoolIds,
        gerrant: vendor('gerrant', gerrant),
        harry: vendor('harry', harry),
    };
}

/** The gather catalog file name under `crates/api/data/game-data/`. */
export const GATHER_CATALOG_FILE = 'gather-catalog.json';

/** The gather catalog as schema-2 JSON bytes, keyed by file name. */
export function extractGatherCatalogFiles(
    content: string,
    items: readonly ItemRow[],
    bankCatalog: readonly CatalogBank[],
): Record<string, string> {
    const facts = extractGatherCatalogFacts(content, items, bankCatalog);
    return { [GATHER_CATALOG_FILE]: `${JSON.stringify({ schema: 2, facts }, null, 2)}\n` };
}
