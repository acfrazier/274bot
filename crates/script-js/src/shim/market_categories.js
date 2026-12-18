// Lazy market shelf classifier for catalog helpers (no eager ITEM_DB materialization).
import { ITEM_DB } from '../../data/itemdb.js';

export const CATEGORIES = [
    'Popular', 'Runes', 'Ores', 'Bars', 'Logs', 'Bows', 'Arrows',
    'Weapons', 'Armour', 'Jewellery', 'Gems', 'Herbs', 'Potions',
    'Herblore', 'Food', 'Tools', 'Hides', 'Bones', 'Seeds', 'Other',
];

const HERBS = [
    'guam', 'marrentill', 'tarromin', 'harralander', 'ranarr', 'irit',
    'avantoe', 'kwuarm', 'cadantine', 'lantadyme', 'dwarf weed', 'torstol',
];
const SECONDARIES = [
    'vial', 'eye of newt', 'unicorn horn', 'red spiders', 'limpwurt', 'snape grass',
    'white berries', 'dragon scale', 'wine of zamorak', 'potato cactus', 'jangerberries',
    'chocolate dust', 'pestle and mortar', 'ashes',
];
const GEM_NAMES = new Set([
    'opal', 'uncut opal', 'jade', 'uncut jade', 'red topaz', 'uncut red topaz',
    'sapphire', 'uncut sapphire', 'emerald', 'uncut emerald',
    'ruby', 'uncut ruby', 'diamond', 'uncut diamond', 'dragonstone', 'uncut dragonstone',
]);
const TOOLS = [
    'fishing rod', 'fishing net', 'lobster pot', 'harpoon', 'fishing bait', 'karambwan vessel',
    'tinderbox', 'chisel', 'shears', 'needle', 'spade', 'rake', 'seed dibber', 'watering can',
];
const POPULAR_SHELVES = ['Runes', 'Ores', 'Bars', 'Herbs', 'Gems'];
const POPULAR_SET = new Set([
    'bronze arrow', 'iron arrow', 'steel arrow', 'mithril arrow', 'adamant arrow', 'rune arrow',
    'rune full helm', 'rune platebody', 'rune chainbody', 'rune platelegs', 'rune plateskirt', 'rune kiteshield',
    'rune scimitar', 'rune longsword', 'super attack(3)', 'super strength(3)', 'super defence(3)',
    'superantipoison(3)', 'prayer potion(3)', 'amulet of glory(4)', 'half of a key', 'crystal key',
    'raw lobster', 'lobster', 'raw shark', 'shark', 'feather', 'vial', 'vial of water',
    'rune essence', 'flax', 'bow string',
]);

const has = (name, needles) => needles.some(n => name.includes(n));

export function categoryOf(rec, known = {}) {
    const name = rec.name.toLowerCase();
    const { slot, consumable } = known;
    if (name.includes('chocolate bar')) return 'Food';
    if (/\brunes?$/.test(name) || name.includes('essence')) return 'Runes';
    if (/\bore$/.test(name)) return 'Ores';
    if (/\bbar$/.test(name)) return 'Bars';
    if (/\blogs?$/.test(name)) return 'Logs';
    if (name.includes('arrow') || name.includes('bolt') || name.includes('dart')) return 'Arrows';
    if (name.includes('bow') && !name.includes('bow string') && !name.includes('bowl')) return 'Bows';
    if (name.includes('bones')) return 'Bones';
    if (name.includes('seed')) return 'Seeds';
    if (name.includes('hide') || name.includes('leather')) return 'Hides';
    if (/\(\d\)$/.test(name) || name.includes('potion')) return 'Potions';
    if (has(name, HERBS)) return 'Herbs';
    if (has(name, SECONDARIES)) return 'Herblore';
    if (GEM_NAMES.has(name)) return 'Gems';
    if (consumable === 'eat' || consumable === 'drink' || /^raw /.test(name) || name.includes('burnt')) return 'Food';
    if (has(name, TOOLS)) return 'Tools';
    if (slot === 'righthand') return 'Weapons';
    if (slot === 'ring' || slot === 'front') return 'Jewellery';
    if (slot !== undefined) return 'Armour';
    return 'Other';
}

export function isPopular(rec, known = {}) {
    return POPULAR_SET.has(rec.name.trim().toLowerCase()) || POPULAR_SHELVES.includes(categoryOf(rec, known));
}

let slots = null;
function knownOf(id) {
    if (slots === null) {
        slots = new Map();
        for (const r of ITEM_DB) slots.set(r.id, { slot: r.slot, consumable: r.consumable });
    }
    return slots.get(id) ?? {};
}

export function shelves(cat) {
    const out = new Map(CATEGORIES.map(name => [name, []]));
    for (const rec of cat.items) {
        const known = knownOf(rec.id);
        out.get(categoryOf(rec, known)).push(rec);
        if (isPopular(rec, known)) out.get('Popular').push(rec);
    }
    return out;
}

export function shelfOf(rec) {
    return categoryOf(rec, knownOf(rec.id));
}
