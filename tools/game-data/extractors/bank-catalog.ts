import fs from 'node:fs';
import path from 'node:path';
import { parsePack, parseMapsquarePath, parseJm2LinkBelow, parseJm2LocPlacements, parseJm2NpcPlacements, worldFromMapsquare, placementMapFiles } from './common.ts';
import { parseSections, walkContent } from './gathering-content.ts';
import type { NpcBankAccess } from './banks.ts';

/**
 * Content-derived bank discovery. Bank banks are found from the selected map
 * pack and content configs only — no foreign source, no committed coordinates.
 * Booth banks come from `Bank booth` loc placements, chest banks from the
 * `Shantay chest` / `Open chest`+`Bank` loc placements, and standalone NPC
 * banks from content-derived banker NPC placements that are not already part of
 * a booth or chest cluster. Display names come from `maps/labels.txt` (with
 * East/West disambiguation), the NPC's content area directory, or the small
 * coordinate-free rule table below.
 */

type Tile = { x: number; z: number; level: number };

/** The schema-1 catalog row shape `bankCatalogJson` and `crates/api` consume. */
export type CatalogBank = {
    name: string; tile: Tile;
    approach?: Tile;
    requires?: { skill?: { name: string; level: number }; quest?: string; setting?: string };
    access?: { name: string; op: string; openFirst?: { name: string; op: string } };
    npcAccess?: { name: string; op: string; choose?: string };
};

type Placement = { x: number; z: number; level: number };

/**
 * The map labels that name a bank place, mapped to the canonical display name
 * the catalog uses (normalization baked in: "Seers' Village" -> "Seers",
 * "Draynor Village" -> "Draynor"). Keys are the joined label text from
 * `maps/labels.txt` ('/' line-breaks folded to spaces). Coordinate-free: names
 * only, no tile. A label absent from this table can never name a bank.
 */
const BANK_LABELS: Readonly<Record<string, string>> = {
    Varrock: 'Varrock',
    'Al Kharid': 'Al Kharid',
    'Draynor Village': 'Draynor',
    Falador: 'Falador',
    Edgeville: 'Edgeville',
    "Seers' Village": 'Seers',
    Catherby: 'Catherby',
    Yanille: 'Yanille',
    'East Ardougne': 'Ardougne East',
    'West Ardougne': 'Ardougne West',
    Canifis: 'Canifis',
    'Shilo Village': 'Shilo Village',
    'Fishing Guild': 'Fishing Guild',
    "Legends' Guild": 'Legends Guild',
    'Shantay Pass': 'Shantay Pass',
    'Mage Arena': 'Mage Arena',
    'Duel Arena': 'Duel Arena',
    'Grand Tree': 'Grand Tree',
    'Tree Gnome Stronghold': 'Tree Gnome Stronghold',
};

/**
 * Label text with possessive apostrophes removed, so revision-specific spellings
 * (`Legends' Guild` vs `Legends Guild`, `Seers' Village` vs `Seers's Village`)
 * resolve to one canonical bank place. Coordinate-free: a name transform only.
 */
function normalizeLabel(name: string): string {
    return name.replace(/'/g, '');
}

/** BANK_LABELS keyed by {@link normalizeLabel}, for apostrophe-insensitive lookup. */
const BANK_LABELS_NORMALIZED: Readonly<Record<string, string>> = Object.fromEntries(
    Object.entries(BANK_LABELS).map(([key, display]) => [normalizeLabel(key), display]),
);

/**
 * Per-bank gates and special accesses keyed by canonical display name. The
 * quest/setting/skill gates and the chest object identities are content facts;
 * the setting strings match the hardcoded names in `crates/api/src/named_banks.rs`.
 * Coordinate-free: no tile, no item id, no price.
 */
type BankRule = {
    quest?: string;
    setting?: string;
    skill?: { name: string; level: number };
    object?: { name: string; op: string };
    openFirst?: { name: string; op: string };
};
const BANK_RULES: Readonly<Record<string, BankRule>> = {
    Canifis: { quest: 'Priest in Peril' },
    'Shilo Village': { quest: 'Shilo Village' },
    Zanaris: { quest: 'Lost City', setting: 'useZanarisBank' },
    'Legends Guild': { quest: 'Legends Quest' },
    'Mage Arena': { setting: 'useMageBank' },
    'Fishing Guild': { skill: { name: 'fishing', level: 68 } },
    'Duel Arena': { object: { name: 'Open chest', op: 'Bank' }, openFirst: { name: 'Closed chest', op: 'Open' } },
    'Shantay Pass': { object: { name: 'Shantay chest', op: 'Open' } },
};

/**
 * Canonical display name for an NPC bank whose placement has neither a nearby
 * map label nor a content area directory. Coordinate-free (a name only).
 */
const NPC_BANK_NAMES: Readonly<Record<string, string>> = {
    fairy_banker: 'Zanaris',
};

/**
 * Extra banks present in selected content that are intentionally omitted from
 * the catalog roster (coordinate-free names only): Tree Gnome Stronghold's
 * south bank is distinct from Grand Tree (keeps it from splitting Grand Tree
 * or renaming woodcutting.grand_tree.e), and Miscellania has no nav/quest gate
 * support yet.
 */
const EXCLUDED_BANKS = new Set(['Tree Gnome Stronghold', 'Miscellania']);

/**
 * The canonical roster order of the derived banks: the historical `BANK_LOCATIONS`
 * order, so `NamedBankFacts`, the generated catalog and any UI dropdown stay
 * stable across regenerations. Coordinate-free: display names only. Banks the
 * selected content adds in future sort alphabetically after this roster.
 */
const CANONICAL_BANK_ORDER: readonly string[] = [
    'Varrock East',
    'Varrock West',
    'Al Kharid',
    'Draynor',
    'Falador East',
    'Falador West',
    'Edgeville',
    'Seers',
    'Catherby',
    'Yanille',
    'Ardougne West',
    'Ardougne East',
    'Canifis',
    'Shilo Village',
    'Zanaris',
    'Fishing Guild',
    'Legends Guild',
    'Shantay Pass',
    'Mage Arena',
    'Grand Tree',
    'Duel Arena',
];

/** Canonical rank of a bank display name; unknown banks rank after the whole roster. */
function canonicalBankRank(name: string): number {
    const index = CANONICAL_BANK_ORDER.indexOf(name);
    return index === -1 ? CANONICAL_BANK_ORDER.length : index;
}

/**
 * The Mage Arena bank sits in Gundai's cellar, and the surface route to it
 * starts at the arena's cellar ladder: the `magearena_ladder_to_cellar` loc,
 * the only content identity of the ladder that drops into the cellar bank.
 * Coordinate-free: the alias is a content name, and the approach tile comes
 * from the selected `.jm2` placement of that loc.
 */
const MAGE_ARENA_APPROACH_LOC = 'magearena_ladder_to_cellar';

const CLUSTER_RADIUS = 16;
const LABEL_RADIUS = 70;
const NEAR_RADIUS = 14;

/** Single-linkage cluster of same-plane placements within `CLUSTER_RADIUS` (Chebyshev). */
function cluster<T extends Placement>(placements: readonly T[]): T[][] {
    const clusters: T[][] = [];
    const assigned = new Array<boolean>(placements.length).fill(false);
    for (let seed = 0; seed < placements.length; seed++) {
        if (assigned[seed]) continue;
        const clusterRows: T[] = [];
        const queue = [seed];
        assigned[seed] = true;
        for (let head = 0; head < queue.length; head++) {
            const row = placements[queue[head]];
            clusterRows.push(row);
            for (let other = 0; other < placements.length; other++) {
                if (assigned[other]) continue;
                const candidate = placements[other];
                if (candidate.level !== row.level) continue;
                if (Math.max(Math.abs(candidate.x - row.x), Math.abs(candidate.z - row.z)) <= CLUSTER_RADIUS) {
                    assigned[other] = true;
                    queue.push(other);
                }
            }
        }
        clusters.push(clusterRows);
    }
    return clusters;
}

/** The centroid tile of a cluster (rounded), the bank's anchor tile. */
function centroid(rows: readonly Placement[]): Tile {
    let x = 0, z = 0, level = rows[0].level;
    for (const row of rows) { x += row.x; z += row.z; }
    return { x: Math.round(x / rows.length), z: Math.round(z / rows.length), level };
}

/**
 * Map labels keyed by joined display text ('/' line-breaks folded to spaces),
 * value = tile (plane-agnostic: a label marks the place, not a floor).
 */
function parseLabels(content: string): Map<string, { x: number; z: number }> {
    const text = fs.readFileSync(path.join(content, 'maps/labels.txt'), 'utf8');
    const labels = new Map<string, { x: number; z: number }>();
    for (const raw of text.split(/\r?\n/)) {
        const line = raw.trim();
        if (!line.startsWith('=')) continue;
        const eq = line.indexOf('=');
        const rest = line.slice(eq + 1);
        const lastComma = rest.lastIndexOf(',');
        const zComma = rest.lastIndexOf(',', lastComma - 1);
        const xComma = rest.lastIndexOf(',', zComma - 1);
        if (xComma <= 0 || lastComma <= zComma || zComma <= xComma) throw new Error(`bank catalog: malformed label ${line}`);
        const name = rest.slice(0, xComma).split('/').map((part) => part.trim()).filter(Boolean).join(' ');
        const x = Number(rest.slice(xComma + 1, zComma));
        const z = Number(rest.slice(zComma + 1, lastComma));
        if (!name || !Number.isInteger(x) || !Number.isInteger(z)) throw new Error(`bank catalog: malformed label ${line}`);
        labels.set(name, { x, z });
    }
    return labels;
}

/** Nearest bank label (one in `BANK_LABELS`, apostrophe-insensitive) within `LABEL_RADIUS`; returns its display name, or null. */
function nearestBankLabel(labels: ReadonlyMap<string, { x: number; z: number }>, tile: Placement): string | null {
    let best: string | null = null;
    let bestDistance = Infinity;
    for (const [name, label] of labels) {
        const display = BANK_LABELS_NORMALIZED[normalizeLabel(name)];
        if (display === undefined) continue;
        const distance = Math.hypot(label.x - tile.x, label.z - tile.z);
        if (distance < bestDistance) { bestDistance = distance; best = display; }
    }
    return bestDistance <= LABEL_RADIUS ? best : null;
}

/** `area_mage_arena` / `game_duelarena` path segment -> `Mage Arena` / `Duel Arena`, else null. */
function areaDirectoryName(file: string): string | null {
    for (const segment of file.split('/')) {
        const match = /^(?:area|areas|game)_(.+)$/.exec(segment);
        if (match) return match[1].split('_').map((word) => word.charAt(0).toUpperCase() + word.slice(1)).join(' ');
    }
    return null;
}

/** A loc config relevant to bank discovery. */
type LocConfig = { alias: string; name: string | undefined; ops: string[]; file: string };

export function extractBankCatalog(content: string, npcAccesses: readonly NpcBankAccess[]): CatalogBank[] {
    // ---- content configs ----
    const locConfigs = new Map<string, LocConfig>();
    for (const file of walkContent(content, 'scripts', ['.loc'])) {
        for (const section of parseSections(file, fs.readFileSync(path.join(content, file), 'utf8'))) {
            if (locConfigs.has(section.name)) throw new Error(`bank catalog: duplicate loc config ${section.name}`);
            const ops: string[] = [];
            for (let index = 1; index <= 5; index++) {
                const op = section.props.get(`op${index}`)?.[0];
                if (op !== undefined) ops.push(op);
            }
            locConfigs.set(section.name, { alias: section.name, name: section.props.get('name')?.[0], ops, file: section.span.file });
        }
    }
    const packedLocs = new Map([...parsePack(fs.readFileSync(path.join(content, 'pack/loc.pack'), 'utf8'))].map(([alias, id]) => [id, alias]));
    const isBooth = (config: LocConfig) => config.name === 'Bank booth';
    const isChest = (config: LocConfig) => config.name === 'Shantay chest' || (config.name === 'Open chest' && config.ops.includes('Bank'));

    // ---- placements ----
    const maps = placementMapFiles(content);
    const boothPlacements: Placement[] = [];
    const chestPlacements: Placement[] = [];
    const ladderPlacements: Placement[] = [];
    const npcPlacements = new Map<number, Placement[]>();
    for (const map of maps) {
        const { mx, mz } = parseMapsquarePath(map);
        const text = fs.readFileSync(path.join(content, map), 'utf8');
        const linkBelow = parseJm2LinkBelow(text);
        for (const placement of parseJm2LocPlacements(text, new Set(packedLocs.keys()))) {
            const config = locConfigs.get(packedLocs.get(placement.loc_id)!);
            if (!config) continue;
            const level = linkBelow.has(`${placement.lx},${placement.lz}`) ? placement.plane - 1 : placement.plane;
            if (level < 0) continue;
            const { x, z } = worldFromMapsquare(mx, mz, placement.lx, placement.lz, level);
            const tile: Placement = { x, z, level };
            if (packedLocs.get(placement.loc_id) === MAGE_ARENA_APPROACH_LOC) ladderPlacements.push(tile);
            if (isBooth(config)) boothPlacements.push(tile);
            else if (isChest(config)) chestPlacements.push(tile);
        }
        for (const placement of parseJm2NpcPlacements(text)) {
            const { x, z, plane } = worldFromMapsquare(mx, mz, placement.lx, placement.lz, placement.plane);
            const rows = npcPlacements.get(placement.npc_id) ?? [];
            rows.push({ x, z, level: plane });
            npcPlacements.set(placement.npc_id, rows);
        }
    }

    // ---- object banks ----
    const objectBanks: { tile: Tile; kind: 'booth' | 'chest' }[] = [];
    for (const rows of cluster(boothPlacements)) objectBanks.push({ tile: centroid(rows), kind: 'booth' });
    for (const rows of cluster(chestPlacements)) objectBanks.push({ tile: centroid(rows), kind: 'chest' });

    // ---- NPC banks: suppress placements already covered by an object bank ----
    // A banker standing beside a booth/chest bank belongs to it even across a
    // floor (Canifis: booths on level 1, the werewolf banker on level 0), so
    // proximity is level-agnostic.
    const covered = (tile: Placement) => objectBanks.some((bank) =>
        Math.max(Math.abs(bank.tile.x - tile.x), Math.abs(bank.tile.z - tile.z)) <= NEAR_RADIUS);
    const npcBanks: { access: NpcBankAccess; placements: Placement[] }[] = [];
    for (const access of npcAccesses) {
        const placements = (npcPlacements.get(access.id) ?? []).filter((tile) => !covered(tile));
        if (placements.length === 0) continue;
        npcBanks.push({ access, placements });
    }

    // ---- naming ----
    // Map labels are the display-name source. Only labels that name a known
    // bank place (BANK_LABELS) may name a cluster, so nearby non-bank labels
    // (Market, Zoo, Kandarin, Wizards' Guild, White Knights' Castle) can never
    // hijack a bank cluster. A place with two clusters (Varrock, Falador) or
    // two directional labels (Ardougne) splits West (smaller x) / East.
    const labels = parseLabels(content);
    const objectClusters = {
        booth: cluster(boothPlacements),
        chest: cluster(chestPlacements),
    };
    // Each object cluster takes its nearest bank label within LABEL_RADIUS.
    // Clusters of one place (East/West suffix stripped) group together; a place
    // with two clusters splits West (smaller x) / East. A cluster with no bank
    // label within the radius is not a bank (e.g. the Tutorial Island booths).
    interface PlaceCluster { name: string; rows: Placement[]; kind: 'booth' | 'chest'; }
    const clustersByPlace = new Map<string, PlaceCluster[]>();
    for (const kind of ['booth', 'chest'] as const) {
        for (const rows of objectClusters[kind]) {
            const tile = centroid(rows);
            const label = nearestBankLabel(labels, tile);
            if (label === null) continue;
            const name = label;
            const place = name.replace(/ (East|West)$/, '');
            const key = `${kind}:${place}`;
            const list = clustersByPlace.get(key) ?? [];
            list.push({ name, rows, kind });
            clustersByPlace.set(key, list);
        }
    }

    const banks: CatalogBank[] = [];
    const usedNames = new Set<string>();
    const pushBank = (name: string, tile: Placement, access: CatalogBank['access'] | undefined, npcAccess: CatalogBank['npcAccess'] | undefined) => {
        if (EXCLUDED_BANKS.has(name)) return;
        if (usedNames.has(name)) throw new Error(`bank catalog: duplicate bank name ${name}`);
        usedNames.add(name);
        const rule = BANK_RULES[name];
        const bank: CatalogBank = { name, tile };
        if (access !== undefined) bank.access = access;
        if (npcAccess !== undefined) bank.npcAccess = npcAccess;
        if (rule !== undefined) {
            bank.requires = {};
            if (rule.quest !== undefined) bank.requires.quest = rule.quest;
            if (rule.setting !== undefined) bank.requires.setting = rule.setting;
            if (rule.skill !== undefined) bank.requires.skill = { ...rule.skill };
            if (rule.object !== undefined || rule.openFirst !== undefined) {
                bank.access = {
                    name: rule.object?.name ?? access?.name ?? 'Bank booth',
                    op: rule.object?.op ?? access?.op ?? 'Use-quickly',
                    ...(rule.openFirst !== undefined ? { openFirst: { ...rule.openFirst } } : {}),
                };
            }
        }
        banks.push(bank);
    };
    for (const clusters of clustersByPlace.values()) {
        clusters.sort((a, b) => centroid(a.rows).x - centroid(b.rows).x);
        clusters.forEach((candidate, index) => {
            const tile = centroid(candidate.rows);
            // A place with two clusters is the same bank split East/West; the
            // base name drops any directional suffix the label carried.
            const place = candidate.name.replace(/ (East|West)$/, '');
            const name = clusters.length === 2 ? `${place} ${index === 0 ? 'West' : 'East'}` : candidate.name;
            pushBank(name, tile, undefined, undefined);
        });
    }

    // Derive a display name for each NPC bank, then merge NPC configs that name
    // the same bank (banker1 and banker2 are two configs for one Legends Guild
    // bank). The merged bank keeps the config that offers a bank `choose`.
    // A banker with no derivable name is not a catalog bank: 274/289 name every
    // NPC bank, but other revisions carry extra bankers (elf, TzHaar, dwarven
    // cities) outside the curated set, and an un-nameable banker is dropped
    // rather than guessed at.
    const npcByName = new Map<string, { access: NpcBankAccess; placements: Placement[] }>();
    for (const { access, placements } of npcBanks) {
        const tile = centroid(placements);
        let name: string | null = null;
        const label = nearestBankLabel(labels, tile);
        if (label !== null) name = label;
        if (name === null) {
            // Area-directory fallback from the NPC config or any handler source.
            const sources = [access.sources[0]?.file, ...access.sources.slice(1).map((span) => span.file)];
            for (const file of sources) {
                if (file === undefined) continue;
                const area = areaDirectoryName(file);
                if (area !== null) { name = area; break; }
            }
        }
        if (name === null) name = NPC_BANK_NAMES[access.alias] ?? null;
        if (name === null) continue;
        const existing = npcByName.get(name);
        if (existing !== undefined) {
            existing.placements.push(...placements);
            if (access.choose !== null && existing.access.choose === null) existing.access = access;
        } else {
            npcByName.set(name, { access, placements: [...placements] });
        }
    }
    for (const [name, { access, placements }] of npcByName) {
        const tile = centroid(placements);
        // A bank whose rule names a chest object (Duel Arena) is an object bank:
        // the chest is the access, so the NPC that located it is not recorded.
        const asObject = BANK_RULES[name]?.object !== undefined;
        const npcAccess: CatalogBank['npcAccess'] | undefined = asObject
            ? undefined
            : { name: access.name, op: access.action };
        if (npcAccess !== undefined && access.choose !== null) npcAccess.choose = access.choose;
        pushBank(name, tile, undefined, npcAccess);
    }

    // ---- Mage Arena approach ----
    // The bank row exists only when the selected content derives it (Gundai's
    // placement). The cellar ladder is optional content: revision 377 carries
    // the loc config but no placement, so no placement leaves the approach
    // unset; an ambiguous roster of placements refuses generation.
    const mageArena = banks.find((bank) => bank.name === 'Mage Arena');
    if (mageArena !== undefined && ladderPlacements.length > 0) {
        if (ladderPlacements.length > 1) {
            throw new Error(`bank catalog: ${MAGE_ARENA_APPROACH_LOC} has ${ladderPlacements.length} placements, expected exactly 1`);
        }
        mageArena.approach = ladderPlacements[0];
    }

    if (banks.length === 0) throw new Error('bank catalog: no banks derived');
    // Canonical roster order first, then any future bank alphabetically, so
    // the generated catalog, `NamedBankFacts` and UI dropdowns stay stable.
    banks.sort((a, b) => canonicalBankRank(a.name) - canonicalBankRank(b.name) || a.name.localeCompare(b.name));
    return banks;
}