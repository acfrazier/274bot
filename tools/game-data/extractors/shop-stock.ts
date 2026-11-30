import fs from 'node:fs';
import path from 'node:path';
import { integer } from './common.ts';

/**
 * Shop stock and restock facts for every shop an NPC owns.
 *
 * The engine restocks a shop inventory in `World.processCleanup`
 * (`engine/src/engine/World.ts:1173-1198`): only an inv with `restock=yes`, and
 * for each `stockN=<obj>,<baseline>,<rate>` row, one unit is added when the stock is below the
 * baseline and the engine tick is a multiple of the rate. The keeper-to-inv join is the
 * `param=owned_shop,<inv>` row of the NPC config (`shop.rs2:14`).
 */
export type ShopStockItemFact = { obj: string; baseline: number; restockTicks: number };
export type ShopStockRowFact = { inv: string; restock: boolean; keepers: string[]; items: ShopStockItemFact[] };

/** Raw `stockN=` values stay unparsed until an NPC owns the inv: other invs (skill guides) use other shapes. */
type InvStock = { restock: boolean; stock: string[] };

/** Every `.inv` section with at least one `stockN=` row: its `restock` flag and the raw row values. */
export function parseInvStockSections(text: string): Map<string, InvStock> {
    const sections = new Map<string, InvStock>();
    let current: string | null = null;
    let restock = false;
    let stock: string[] = [];
    const close = () => {
        if (current !== null && stock.length > 0) {
            if (sections.has(current)) throw new Error(`${current}: inv defined twice in one file`);
            sections.set(current, { restock, stock });
        }
    };
    for (const raw of text.split(/\r?\n/)) {
        const line = raw.trim();
        if (line.startsWith('[') && line.endsWith(']')) {
            close();
            current = line.slice(1, -1);
            restock = false;
            stock = [];
            continue;
        }
        if (current === null) continue;
        if (line.startsWith('restock=')) {
            restock = line.slice('restock='.length) === 'yes';
        } else if (/^stock\d+=/.test(line)) {
            stock.push(line);
        }
    }
    close();
    return sections;
}

/** Every NPC config with a `param=owned_shop,<inv>` row, as config alias to inv name. */
export function parseNpcOwnedShops(text: string): Map<string, string> {
    const owners = new Map<string, string>();
    let current: string | null = null;
    for (const raw of text.split(/\r?\n/)) {
        const line = raw.trim();
        if (line.startsWith('[') && line.endsWith(']')) {
            current = line.slice(1, -1);
            continue;
        }
        if (current === null || !line.startsWith('param=owned_shop,')) continue;
        const inv = line.slice('param=owned_shop,'.length).trim();
        if (inv === '') throw new Error(`${current}: empty owned_shop`);
        owners.set(current, inv);
    }
    return owners;
}

function filesUnder(content: string, directory: string, suffix: string): string[] {
    const files: string[] = [];
    const walk = (absolute: string) => {
        for (const entry of fs.readdirSync(absolute, { withFileTypes: true })) {
            const child = path.join(absolute, entry.name);
            if (entry.isDirectory()) walk(child);
            else if (entry.name.endsWith(suffix)) files.push(child);
        }
    };
    const rootDirectory = path.join(content, directory);
    if (!fs.existsSync(rootDirectory)) throw new Error(`${directory}: required directory missing`);
    walk(rootDirectory);
    return files.sort();
}

/**
 * The shop rows of one content tree, sorted by inv name. Every shop needs an owning keeper and
 * every stocked alias must be a known item. An inv or a keeper defined twice with different
 * content refuses generation.
 */
export function extractShopStock(content: string, itemAliases: ReadonlySet<string>): { rows: ShopStockRowFact[] } {
    const invs = new Map<string, InvStock>();
    for (const file of filesUnder(content, 'scripts', '.inv')) {
        for (const [inv, stock] of parseInvStockSections(fs.readFileSync(file, 'utf8'))) {
            const seen = invs.get(inv);
            if (seen && JSON.stringify(seen) !== JSON.stringify(stock)) throw new Error(`${inv}: inv defined twice with different stock`);
            invs.set(inv, stock);
        }
    }
    const keepers = new Map<string, string[]>();
    const owners = new Map<string, string>();
    for (const file of filesUnder(content, 'scripts', '.npc')) {
        for (const [config, inv] of parseNpcOwnedShops(fs.readFileSync(file, 'utf8'))) {
            const seen = owners.get(config);
            if (seen !== undefined && seen !== inv) throw new Error(`${config}: owned_shop ${seen} and ${inv}`);
            if (seen === undefined) keepers.set(inv, [...(keepers.get(inv) ?? []), config]);
            owners.set(config, inv);
        }
    }
    const rows: ShopStockRowFact[] = [];
    for (const [inv, stock] of [...invs].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))) {
        const owned = keepers.get(inv);
        if (!owned) continue;
        const items = stock.stock.map((line): ShopStockItemFact => {
            const parts = line.slice(line.indexOf('=') + 1).split(',');
            if (parts.length < 3) throw new Error(`${inv}: bad stock line ${line}`);
            if (!itemAliases.has(parts[0])) throw new Error(`${inv}: stock row names unknown item ${parts[0]}`);
            return { obj: parts[0], baseline: integer(parts[1], line), restockTicks: integer(parts[2], line) };
        });
        rows.push({ inv, restock: stock.restock, keepers: owned.toSorted(), items });
    }
    for (const inv of new Set(owners.values())) {
        if (!invs.has(inv)) throw new Error(`${inv}: owned_shop names an inv without stock rows`);
    }
    if (rows.length === 0) throw new Error('shop_stock: no shop rows');
    return { rows };
}
