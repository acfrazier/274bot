// Production recipes, field harvests, station placements and shop terms for item-acquisition planning (`289/recipes.json`).
// Every row is read from the selected content tree; nothing is hand-listed. Items are numeric `obj.pack` ids, never
// display names (`unstrung_yew_shortbow` and `yew_shortbow` are both "Yew shortbow"). A construct the extractor does
// not recognise throws, so a changed content script refuses generation instead of producing a silent gap.
import fs from 'node:fs';
import path from 'node:path';
import { integer, parseFreeToPlayZones, parseJm2LocPlacements, parseJm2NpcPlacements, parseMapsquarePath, placementMapFiles, worldFromMapsquare, zoneIndex } from './common.ts';
import { indexContent, parseCoord, parseDbRows, parseSections, spanRef, stripComment, walkContent, type ContentIndex, type DbRow, type Rs2Block, type Section, type Span } from './gathering-content.ts';

export const RECIPES_SCHEMA = 1;

export type RecipeKind = 'smelt' | 'smith' | 'fletch' | 'craft' | 'spin' | 'cook' | 'combine' | 'mill';
export type RecipeSkill = 'smithing' | 'fletching' | 'crafting' | 'cooking';
export type RecipeStation = 'furnace' | 'anvil' | 'spinning_wheel' | 'potters_wheel' | 'pottery_oven' | 'cooking_range' | 'cooking_fire' | 'cooking_surface' | 'windmill';
export type PlaceableStation = Exclude<RecipeStation, 'cooking_surface' | 'windmill'>;
export type RecipeUi = 'direct' | 'make_x' | 'main_make' | 'choice';
export type SiteTile = [number, number, number];
type ItemQty = [number, number];

/** One production process: `inputs` and `outputs` are per process; `tools` are held and kept; `returns` are given back. */
export type RecipeWire = {
    id: string;
    kind: RecipeKind;
    skill: RecipeSkill | null;
    level: number;
    members: boolean;
    station: RecipeStation | null;
    /** Loc click op when the station opens a menu on `oploc1`/`oploc2` (`Smelt`, `Spin`, `Fire`); `null` when triggered by `UseOn`. */
    station_op: string | null;
    inputs: ItemQty[];
    tools: number[];
    outputs: ItemQty[];
    returns: ItemQty[];
    /** Item added when a `stat_roll` fails (burnt food or `crushed_gemstone`), `null` when failure adds nothing. */
    burnt_output: number | null;
    /** Fixed success chance as numerator/denominator, independent of the player's stats. */
    chance: [number, number] | null;
    /** The engine rolls `stat_random` against the player's level, so a run may fail and burn its inputs. */
    stat_roll: boolean;
    /** Quest key that must be complete, from a script gate on the whole recipe. */
    quest: string | null;
    /** `[item, runs]`: the engine uses up one unit of `item` every `runs` runs (a persistent counter). */
    upkeep: [number, number][];
    /** The script refuses to start with a full pack: it tests `inv_freespace(inv) < 1` before it deletes anything. */
    needs_free_slot: boolean;
    /** Post-trigger production interface: none (`direct`), chat Make-X (`make_x`), main make panel (`main_make`), or modal choice (`choice`). */
    ui: RecipeUi;
    /** Object id displayed on the `make_x` or `main_make` menu row (`invis_ring1`, strung bow choice, raw fibre, unfired clay). */
    menu_item: number | null;
    /** Exact option or button text selected on a `choice` modal (`Bread dough.`, `Make @lre@Leather body`, `Thoroughly`). */
    choice_label: string | null;
    source: string;
};

export type HarvestKind = 'container_fill' | 'npc_use' | 'loc_pick';
/** One world interaction that yields an item with no skill script: a fill, a shear, a milking, a pick. */
export type HarvestWire = {
    id: string;
    kind: HarvestKind;
    locs: number[];
    npcs: number[];
    /** Loc interaction op for `loc_pick` rows (`Pick`), read from the target loc config; `null` for `UseOn` rows. */
    op: string | null;
    /** Zone-representative `[x, z, plane]` placements of `locs` outside Tutorial Island. */
    sites: SiteTile[];
    /** Item held for the action: a consumed empty container or a kept tool. */
    held: number | null;
    consumes_held: boolean;
    outputs: ItemQty[];
    members: boolean;
    /** At least one placement of the locs or npcs lies in a `maps/free2play.csv` zone, so a free world can reach it. */
    free: boolean;
    chance: [number, number] | null;
    source: string;
};

/** Placed loc ids and zone-representative world tiles of one production station kind. */
export type StationFactsWire = {
    station: PlaceableStation;
    locs: number[];
    sites: SiteTile[];
};

/** Three-stage windmill geometry read from `hopper.loc` (`hopper_coord`, `millbase_coord`) and `.jm2` control placements. */
export type WindmillWire = {
    hopper: SiteTile;
    controls: SiteTile;
    bin: SiteTile;
    hopper_locs: number[];
    control_locs: number[];
    bin_locs: number[];
    control_op: string;
    bin_op: string;
    free: boolean;
    source: string;
};

/** Selling terms of one NPC-owned shop inv; the stock itself is the `shop_stock` family of `289.json`. */
export type ShopTermsWire = {
    inv: string;
    keepers: string[];
    sell: number;
    buy: number;
    delta: number;
    scope: string;
    allstock: boolean;
    /** At least one keeper placement lies in a `maps/free2play.csv` zone, so a free world can reach the shop. */
    free: boolean;
    source: string;
};

/**
 * `free_zones` are the level-0 zone keys of `maps/free2play.csv` (`zoneIndex(x, z, 0)`), ascending: the engine loads a
 * placed loc or npc on a free world only when its tile's level-0 zone is listed (`GameMap.isFreeToPlay` ignores the level).
 */
export type RecipesFacts = {
    recipes: RecipeWire[];
    harvests: HarvestWire[];
    stations: StationFactsWire[];
    windmills: WindmillWire[];
    shops: ShopTermsWire[];
    free_zones: number[];
};

const cmp = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);
const cmpTile = (a: SiteTile, b: SiteTile) => a[2] - b[2] || a[0] - b[0] || a[1] - b[1];

class Content {
    constructor(readonly index: ContentIndex) { }

    id(alias: string, why: string): number {
        const id = this.index.packs.obj.get(alias);
        if (id === undefined) throw new Error(`${why}: unknown obj ${alias}`);
        return id;
    }

    locId(alias: string, why: string): number {
        const id = this.index.packs.loc.get(alias);
        if (id === undefined) throw new Error(`${why}: unknown loc ${alias}`);
        return id;
    }

    members(alias: string): boolean {
        const section = this.index.obj.get(alias);
        if (!section) throw new Error(`obj ${alias}: no config section`);
        return section.props.get('members')?.[0] === 'yes';
    }

    obj(alias: string): Section {
        const section = this.index.obj.get(alias);
        if (!section) throw new Error(`obj ${alias}: no config section`);
        return section;
    }

    loc(alias: string): Section {
        const section = this.index.loc.get(alias);
        if (!section) throw new Error(`loc ${alias}: no config section`);
        return section;
    }

    /** Objs carrying `param=<param>,...`, in config order, with the param value. */
    objsWithParam(param: string): { alias: string; value: string; span: Span }[] {
        const out: { alias: string; value: string; span: Span }[] = [];
        for (const section of this.index.obj.all()) {
            const value = section.params.get(param);
            if (value) out.push({ alias: section.name, value: value[0]!, span: section.span });
        }
        return out;
    }

    locsInCategory(category: string): Section[] {
        return this.index.loc.all().filter((section) => section.props.get('category')?.[0] === category);
    }

    categoryLocs(category: string, opSlot?: 'op1' | 'op2'): Section[] {
        const trigger = opSlot ? `oploc${opSlot.slice(2)}` : null;
        return this.locsInCategory(category).filter((section) => {
            if (this.index.headers.has(`oplocu,${section.name}`)) return false;
            if (!opSlot || !trigger) return true;
            return section.props.has(opSlot) && !this.index.headers.has(`${trigger},${section.name}`);
        });
    }

    categoryOp(category: string, opSlot: 'op1' | 'op2', why: string): string {
        const ops = new Set(
            this.categoryLocs(category, opSlot)
                .map((section) => section.props.get(opSlot)?.[0])
                .filter((v): v is string => Boolean(v)),
        );
        if (ops.size !== 1) throw new Error(`${why}: expected one ${opSlot} across category ${category}, found ${[...ops].join(', ')}`);
        return [...ops][0]!;
    }

    block(file: string, kind: string, name: string): Rs2Block {
        const found = this.index.blocks(file).filter((block) => block.kind === kind && block.name === name);
        if (found.length !== 1) throw new Error(`${file}: expected one [${kind},${name}], found ${found.length}`);
        return found[0]!;
    }

    /** A script body with comments removed, joined by newlines. */
    code(block: Rs2Block): string {
        return block.body.map((line) => stripComment(line.text)).join('\n');
    }
}

function required<T>(value: T | undefined | null, why: string): T {
    if (value === undefined || value === null) throw new Error(why);
    return value;
}

function match(text: string, pattern: RegExp, why: string): RegExpExecArray {
    return required(pattern.exec(text), `content changed: ${why}`);
}

function param(section: Section, key: string): string | undefined {
    return section.params.get(key)?.[0];
}

function paramInt(section: Section, key: string, fallback?: number): number {
    const raw = param(section, key);
    if (raw === undefined) return required(fallback, `${section.name}: missing param ${key}`);
    return integer(raw, `${section.name}.${key}`);
}

function dbField(row: DbRow, key: string): string[] | undefined {
    return row.data.get(key)?.[0]?.values;
}

function dbRequired(row: DbRow, key: string): string[] {
    return required(dbField(row, key), `${row.name}: missing ${key}`);
}

// Recipes are built with item aliases first, so members can be read from the configs, then resolved to ids.
type AliasRecipe = {
    id: string;
    kind: RecipeKind;
    skill: RecipeSkill | null;
    level: number;
    station: RecipeStation | null;
    station_op: string | null;
    inputs: [string, number][];
    tools: string[];
    outputs: [string, number][];
    returns: [string, number][];
    burnt: string | null;
    chance: [number, number] | null;
    stat_roll: boolean;
    quest: string | null;
    upkeep: [string, number][];
    needs_free_slot: boolean;
    ui: RecipeUi;
    menu_item: string | null;
    choice_label: string | null;
    gated: boolean;
    span: Span;
};

function resolve(c: Content, rows: AliasRecipe[]): RecipeWire[] {
    return rows.map((row) => {
        const aliases = [...row.inputs.map(([a]) => a), ...row.outputs.map(([a]) => a)];
        const members = row.gated || aliases.some((alias) => c.members(alias));
        const ids = (pairs: [string, number][]): ItemQty[] => pairs.map(([alias, qty]) => [c.id(alias, row.id), qty]);
        return {
            id: row.id,
            kind: row.kind,
            skill: row.skill,
            level: row.level,
            members,
            station: row.station,
            station_op: row.station_op,
            inputs: ids(row.inputs),
            tools: row.tools.map((alias) => c.id(alias, row.id)),
            outputs: ids(row.outputs),
            returns: ids(row.returns),
            burnt_output: row.burnt ? c.id(row.burnt, `${row.id}: burnt`) : null,
            chance: row.chance,
            stat_roll: row.stat_roll,
            quest: row.quest,
            upkeep: row.upkeep.map(([alias, runs]): [number, number] => [c.id(alias, row.id), runs]),
            needs_free_slot: row.needs_free_slot,
            ui: row.ui,
            menu_item: row.menu_item ? c.id(row.menu_item, `${row.id}: menu_item`) : null,
            choice_label: row.choice_label,
            source: spanRef(row.span),
        };
    });
}

function recipe(partial: Partial<AliasRecipe> & Pick<AliasRecipe, 'id' | 'kind' | 'inputs' | 'outputs' | 'span'>): AliasRecipe {
    return {
        skill: null, level: 0, station: null, station_op: null, tools: [], returns: [], burnt: null,
        chance: null, stat_roll: false, quest: null, upkeep: [], needs_free_slot: false,
        ui: 'direct', menu_item: null, choice_label: null, gated: false, ...partial,
    };
}

function requireText(c: Content, file: string, pattern: RegExp, why: string) {
    match(c.index.text(file), pattern, `${file}: ${why}`);
}

const SMELTING = 'scripts/skill_smithing/scripts/smelting/smelting.rs2';
const SMELTING_STRUCTS = 'scripts/skill_smithing/configs/smelting/smelting.struct';

function smelting(c: Content): AliasRecipe[] {
    const text = c.index.text(SMELTING);
    // `smelting_ore`: iron fails half of its rolls unless a ring of forging is worn (no stat involved).
    match(text, /\$product = iron_bar\)\s*\{[\s\S]*?randominc\(1\) = 1\)/, 'iron bar 1-in-2 refinement failure');
    match(c.code(c.block(SMELTING, 'oploc2', '_smithing_furnace')), /@smelting_interface/, 'furnace op2 opens smelting interface');
    const smeltOp = c.categoryOp('smithing_furnace', 'op2', SMELTING);
    const rows: AliasRecipe[] = [];
    for (const struct of c.index.structs.all()) {
        if (struct.span.file !== SMELTING_STRUCTS) continue;
        const product = required(param(struct, 'product'), `${struct.name}: product`);
        const inputs: [string, number][] = [[required(param(struct, 'ingredient'), `${struct.name}: ingredient`), paramInt(struct, 'bar_count')]];
        const secondary = param(struct, 'ingredient_secondary');
        if (secondary) inputs.push([secondary, paramInt(struct, 'ingredient_secondary_count')]);
        rows.push(recipe({
            id: `smelt:${product}`, kind: 'smelt', skill: 'smithing', level: paramInt(struct, 'levelrequired'),
            station: 'furnace', station_op: smeltOp, ui: 'make_x', menu_item: product,
            inputs, outputs: [[product, 1]], chance: product === 'iron_bar' ? [1, 2] : null, span: struct.span,
        }));
    }
    if (rows.length === 0) throw new Error('smelting: no smelting structs');
    const cannon = 'scripts/skill_smithing/scripts/smelting/cannonballs.rs2';
    const block = c.block(cannon, 'label', 'smelt_cannonballs');
    const body = c.code(block);
    const level = integer(match(body, /stat\(smithing\) < (\d+)/, 'cannonball level')[1]!, 'cannonball level');
    const needs = [...body.matchAll(/inv_total\(inv, (\w+)\) < 1/g)].map((m) => m[1]!);
    const mould = required(needs.find((alias) => alias.endsWith('_mould')), 'cannonball mould');
    const bar = required(needs.find((alias) => !alias.endsWith('_mould')), 'cannonball bar');
    const out = match(body, /inv_add\(inv, (\w+), (\d+)\)/, 'cannonball product');
    rows.push(recipe({
        id: `smelt:${out[1]}`, kind: 'smelt', skill: 'smithing', level, station: 'furnace', inputs: [[bar, 1]], tools: [mould],
        outputs: [[out[1]!, integer(out[2]!, 'cannonball count')]], gated: /map_members = \^false/.test(body), span: block.span,
    }));
    const glass = 'scripts/skill_crafting/scripts/glass/glass.rs2';
    const smelt = c.block(glass, 'label', 'smelt_glass');
    const gbody = c.code(smelt);
    const dels = [...gbody.matchAll(/inv_del\(inv, (\w+), 1\)/g)].map((m) => m[1]!);
    const adds = [...gbody.matchAll(/inv_add\(inv, (\w+), 1\)/g)].map((m) => m[1]!);
    if (dels.length !== 2 || adds.length !== 2) throw new Error(`${glass}: smelt_glass no longer deletes two and adds two items`);
    rows.push(recipe({
        id: `smelt:${adds[1]}`, kind: 'smelt', skill: 'crafting', level: integer(match(gbody, /stat\(crafting\) < (\d+)/, 'glass level')[1]!, 'glass level'),
        station: 'furnace', inputs: dels.map((alias): [string, number] => [alias, 1]), outputs: [[adds[1]!, 1]], returns: [[adds[0]!, 1]],
        gated: /map_members = \^false/.test(gbody), span: smelt.span,
    }));
    return rows;
}

function smithing(c: Content): AliasRecipe[] {
    const file = 'scripts/skill_smithing/configs/smithing/smithing.dbrow';
    const script = 'scripts/skill_smithing/scripts/smithing/smithing.rs2';
    requireText(c, script, /inv_total\(inv, hammer\) < 1/, 'hammer requirement');
    // The interface hides claws until Death Plateau is complete, and dart tips refuse before Tourist Trap teaches darts.
    requireText(c, script, /%death_equiproom < \^death_complete/, 'claws need Death Plateau');
    requireText(c, script, /%desertrescue < \^desertrescue_learned_darts/, 'dart tips need Tourist Trap');
    const rows = parseDbRows(file, c.index.text(file)).filter((row) => row.table === 'smithing');
    if (rows.length === 0) throw new Error(`${file}: no smithing rows`);
    return rows.map((row) => {
        const product = dbRequired(row, 'product')[0]!;
        const quest = product.endsWith('_claws') ? 'death' : product.endsWith('_dart_tip') ? 'desertrescue' : null;
        return recipe({
            id: `smith:${product}`, kind: 'smith', skill: 'smithing', level: integer(dbRequired(row, 'levelrequired')[0]!, row.name),
            station: 'anvil', ui: 'main_make', menu_item: product,
            inputs: [[dbRequired(row, 'bar')[0]!, integer(dbRequired(row, 'bar_amount')[0]!, row.name)]], tools: ['hammer'],
            outputs: [[product, integer(dbRequired(row, 'product_amount')[0]!, row.name)]], quest, span: row.span,
        });
    });
}

const FLETCHING = 'scripts/skill_fletching';

function fletching(c: Content): AliasRecipe[] {
    const rows: AliasRecipe[] = [];
    // Every fletching script refuses a free world, so each row is members-only.
    for (const [file, label] of [['cut_logs.rs2', 'fletch_log'], ['bows.rs2', 'string_bow'], ['arrows.rs2', 'make_arrows'], ['arrows.rs2', 'make_headless_arrows'], ['darts.rs2', 'make_darts'], ['bolts.rs2', 'make_bolts'], ['bolts.rs2', 'make_bolt_tips']] as const) {
        const body = c.code(c.block(`${FLETCHING}/scripts/${file}`, 'label', label));
        match(body, /map_members = \^false/, `${file} ${label} members gate`);
    }
    const cutScript = `${FLETCHING}/scripts/cut_logs.rs2`;
    requireText(c, cutScript, /case knife : @fletch_log/, 'knife cuts logs');
    const shaftMenu = match(c.index.text(cutScript), /def_namedobj \$obj1 = (\w+);/, 'cut_logs shaft menu item')[1]!;
    const logs = `${FLETCHING}/configs/cut_logs/cut_logs.dbrow`;
    for (const row of parseDbRows(logs, c.index.text(logs)).filter((r) => r.table === 'fletch_bow_table')) {
        const log = dbRequired(row, 'log')[0]!;
        const [shortChoice, longChoice] = dbRequired(row, 'objchoices');
        if (!shortChoice || !longChoice) throw new Error(`${row.name}: expected two objchoices`);
        const shafts = integer(dbField(row, 'shafts')?.[0] ?? '0', row.name);
        if (shafts > 0) {
            rows.push(recipe({
                id: `fletch:arrow_shaft:${log}`, kind: 'fletch', skill: 'fletching', level: 1,
                inputs: [[log, 1]], tools: ['knife'], outputs: [['arrow_shaft', shafts]],
                ui: 'make_x', menu_item: shaftMenu, gated: true, span: row.span,
            }));
        }
        for (const [field, menuChoice] of [['shortbow', shortChoice], ['longbow', longChoice]] as const) {
            const [product, level] = dbRequired(row, field);
            rows.push(recipe({
                id: `fletch:${product}:${log}`, kind: 'fletch', skill: 'fletching', level: integer(level!, row.name),
                inputs: [[log, 1]], tools: ['knife'], outputs: [[product!, 1]],
                ui: 'make_x', menu_item: menuChoice, gated: true, span: row.span,
            }));
        }
    }
    const bows = `${FLETCHING}/configs/stringing/bows.dbrow`;
    for (const row of parseDbRows(bows, c.index.text(bows)).filter((r) => r.table === 'fletching_table')) {
        const [product] = dbRequired(row, 'product');
        rows.push(recipe({ id: `fletch:${product}:string`, kind: 'fletch', skill: 'fletching', level: integer(dbRequired(row, 'level')[0]!, row.name), inputs: [[dbRequired(row, 'item')[0]!, 1], ['bow_string', 1]], outputs: [[product!, 1]], gated: true, span: row.span }));
    }
    const headless = c.block(`${FLETCHING}/scripts/arrows.rs2`, 'label', 'make_headless_arrows');
    rows.push(recipe({ id: 'fletch:headless_arrow', kind: 'fletch', skill: 'fletching', level: 1, inputs: [['arrow_shaft', 1], ['feather', 1]], outputs: [['headless_arrow', 1]], gated: true, span: headless.span }));
    // Tips and heads are one stackable unit per product: the engine consumes one of each per unit made.
    const unit = (dir: string, name: string, second: string) => {
        const file = `${FLETCHING}/configs/${dir}/${name}.dbrow`;
        for (const row of parseDbRows(file, c.index.text(file)).filter((r) => r.table === 'fletching_table')) {
            const [product] = dbRequired(row, 'product');
            rows.push(recipe({ id: `fletch:${product}`, kind: 'fletch', skill: 'fletching', level: integer(dbRequired(row, 'level')[0]!, row.name), inputs: [[dbRequired(row, 'item')[0]!, 1], [second, 1]], outputs: [[product!, 1]], gated: true, span: row.span }));
        }
    };
    unit('arrows', 'arrows', 'headless_arrow');
    unit('darts', 'darts', 'feather');
    // `bolts.dbrow` mixes tip cutting (chisel on a gem) and bolt tipping; the chisel handler names the gems that are cut.
    const chisel = match(c.index.text('scripts/skill_crafting/scripts/gem/uncut_gem.rs2'), /case ([\w, ]+) : @make_bolt_tips/, 'chisel bolt-tip handler');
    const cut = new Set(chisel[1]!.split(',').map((alias) => alias.trim()));
    const bolts = `${FLETCHING}/configs/bolts/bolts.dbrow`;
    for (const row of parseDbRows(bolts, c.index.text(bolts)).filter((r) => r.table === 'fletching_table')) {
        const item = dbRequired(row, 'item')[0]!;
        const [product, count] = dbRequired(row, 'product');
        const level = integer(dbRequired(row, 'level')[0]!, row.name);
        if (cut.has(item)) {
            rows.push(recipe({ id: `fletch:${product}:${item}`, kind: 'fletch', skill: 'fletching', level, inputs: [[item, 1]], tools: ['chisel'], outputs: [[product!, integer(count!, row.name)]], gated: true, span: row.span }));
        } else {
            rows.push(recipe({ id: `fletch:${product}`, kind: 'fletch', skill: 'fletching', level, inputs: [[item, 1], ['bolt', 1]], outputs: [[product!, 1]], gated: true, span: row.span }));
        }
    }
    return rows;
}

function spinning(c: Content): AliasRecipe[] {
    const file = 'scripts/skill_crafting/scripts/spinning/spinning.rs2';
    const members = c.code(c.block(file, 'oplocu', '_spinning_wheel'));
    match(members, /case flax :\s*if \(map_members = \^false\)/, 'flax is members-only');
    match(c.code(c.block(file, 'oploc2', '_spinning_wheel')), /~skill_multi2_header/, 'spinning wheel op2 opens make-x menu');
    const spinOp = c.categoryOp('spinning_wheel', 'op2', file);
    return c.objsWithParam('crafting_spinning_struct').map(({ value }) => {
        const struct = required(c.index.structs.get(value), `spinning struct ${value}`);
        const ingredient = required(param(struct, 'ingredient'), `${value}: ingredient`);
        return recipe({
            id: `spin:${param(struct, 'product')}`, kind: 'spin', skill: 'crafting', level: paramInt(struct, 'levelrequire', 0),
            station: 'spinning_wheel', station_op: spinOp, ui: 'make_x', menu_item: ingredient,
            inputs: [[ingredient, 1]], outputs: [[required(param(struct, 'product'), `${value}: product`), 1]], span: struct.span,
        });
    }).filter((row, index, all) => all.findIndex((other) => other.id === row.id) === index);
}

function pottery(c: Content): AliasRecipe[] {
    const file = 'scripts/skill_crafting/scripts/pottery/pottery.rs2';
    const rows: AliasRecipe[] = [];
    const header = c.block(file, 'opheldu', 'clay');
    const sources = match(c.code(header), /case ([\w, ]+) : @make_softclay/, 'softclay water sources')[1]!.split(',').map((alias) => alias.trim());
    for (const water of sources) {
        const empty = required(param(c.obj(water), 'next_obj_stage'), `${water}: next_obj_stage`);
        rows.push(recipe({ id: `craft:softclay:${water}`, kind: 'craft', skill: 'crafting', level: 0, inputs: [['clay', 1], [water, 1]], outputs: [['softclay', 1]], returns: [[empty, 1]], span: header.span }));
    }
    requireText(c, file, /case softclay : @craft_pottery_interface/, 'softclay on the potter\'s wheel');
    requireText(c, file, /case bowl_unfired, piedish_unfired, pot_unfired : @fire_pottery/, 'unfired pottery in the oven');
    match(c.code(c.block(file, 'oploc1', '_pottery_oven')), /@fire_pottery_interface/, 'pottery oven op1 opens make-x menu');
    const fireOp = c.categoryOp('pottery_oven', 'op1', file);
    for (const { alias, value } of c.objsWithParam('crafting_pottery_struct')) {
        const struct = required(c.index.structs.get(value), `pottery struct ${value}`);
        const product = param(struct, 'product');
        if (!product) continue; // `soft_clay` only carries the mixing message
        rows.push(recipe({
            id: `craft:${alias}`, kind: 'craft', skill: 'crafting', level: paramInt(struct, 'levelrequire'),
            station: 'potters_wheel', ui: 'make_x', menu_item: alias,
            inputs: [['softclay', 1]], outputs: [[alias, 1]], span: struct.span,
        }));
        rows.push(recipe({
            id: `craft:${product}:fire`, kind: 'craft', skill: 'crafting', level: 0,
            station: 'pottery_oven', station_op: fireOp, ui: 'make_x', menu_item: alias,
            inputs: [[alias, 1]], outputs: [[product, 1]], stat_roll: true, span: struct.span,
        }));
    }
    return rows;
}

function jewellery(c: Content): AliasRecipe[] {
    const rows: AliasRecipe[] = [];
    const file = 'scripts/skill_crafting/scripts/jewellery/jewellery.rs2';
    const structOf = (alias: string) => {
        const name = required(param(c.obj(alias), 'crafting_jewelry_struct'), `${alias}: crafting_jewelry_struct`);
        return required(c.index.structs.get(name), `jewellery struct ${name}`);
    };
    const gold = c.block(file, 'label', 'craft_gold_interface');
    const body = c.code(gold);
    match(body, /def_int \$ruby_total/, 'gold interface gem census');
    const invFile = 'scripts/skill_crafting/configs/jewellery/jewellery.inv';
    const defaults = new Map<string, string>();
    for (const inv of parseSections(invFile, c.index.text(invFile))) {
        const stock = required(inv.props.get('stock1')?.[0], `${inv.name}: stock1`);
        defaults.set(inv.name, stock.split(',')[0]!);
    }
    const mouldFor = new Map<string, string>();
    const products = new Map<string, Set<string>>();
    let mould: string | null = null;
    for (const line of body.split('\n')) {
        const moulded = /inv_total\(inv, (\w+_mould)\) > 0\)/.exec(line);
        if (moulded) mould = moulded[1]!;
        const slot = /inv_setslot\((crafting_make_\w+), \d+, (\w+), 1\)/.exec(line);
        if (!slot) continue;
        const inv = slot[1]!;
        mouldFor.set(inv, required(mould, `${inv}: slot before any mould check`));
        (products.get(inv) ?? products.set(inv, new Set()).get(inv)!).add(slot[2]!);
    }
    if (mouldFor.size !== defaults.size) throw new Error(`${file}: gold interface covers ${mouldFor.size} of ${defaults.size} jewellery invs`);
    requireText(c, file, /def_obj \$bar = gold_bar;/, 'gold bar is the jewellery metal');
    for (const [inv, moulds] of mouldFor) {
        for (const alias of [defaults.get(inv)!, ...products.get(inv)!]) {
            const struct = structOf(alias);
            const product = required(param(struct, 'product'), `${struct.name}: product`);
            const gem = param(struct, 'gem');
            rows.push(recipe({
                id: `craft:${product}`, kind: 'craft', skill: 'crafting', level: paramInt(struct, 'levelrequired'),
                station: 'furnace', ui: 'main_make', menu_item: alias,
                inputs: [['gold_bar', 1], ...(gem ? [[gem, 1] as [string, number]] : [])], tools: [moulds], outputs: [[product, 1]], span: struct.span,
            }));
        }
    }
    // Silver symbols and the sickle: the struct names its own mould, and the silver script opens skill_multi2/3.
    requireText(c, file, /~skill_multi3\(nostringsnake/, 'silver crafting uses make-x menu');
    for (const section of c.index.structs.all()) {
        if (section.span.file !== 'scripts/skill_crafting/configs/jewellery/jewellery.struct') continue;
        const mouldAlias = param(section, 'mould');
        if (!mouldAlias) continue;
        const product = required(param(section, 'product'), `${section.name}: product`);
        rows.push(recipe({
            id: `craft:${product}`, kind: 'craft', skill: 'crafting', level: paramInt(section, 'levelrequired'),
            station: 'furnace', ui: 'make_x', menu_item: product,
            inputs: [['silver_bar', 1]], tools: [mouldAlias], outputs: [[product, 1]], span: section.span,
        }));
        match(c.code(c.block(file, 'queue', 'craft_silver')), /inv_del\(inv, silver_bar, 1\)/, 'silver is cast one bar per item');
    }
    // Stringing: an unstrung product plus a ball of wool, no level.
    const string = 'scripts/skill_crafting/scripts/jewellery/stringing.rs2';
    const stringing = c.code(c.block(string, 'label', 'string_amulet'));
    match(stringing, /inv_del\(inv, ball_of_wool, 1\)/, 'stringing consumes a ball of wool');
    for (const section of c.index.structs.all()) {
        const strung = param(section, 'strung');
        if (!strung) continue;
        const unstrung = required(param(section, 'product'), `${section.name}: product`);
        rows.push(recipe({ id: `craft:${strung}`, kind: 'craft', level: 0, inputs: [[unstrung, 1], ['ball_of_wool', 1]], outputs: [[strung, 1]], span: section.span }));
    }
    return rows;
}

function glassBlowing(c: Content): AliasRecipe[] {
    const file = 'scripts/skill_crafting/scripts/glass/glass.rs2';
    const block = c.block(file, 'label', 'craft_glass_interface');
    const body = c.code(block);
    const gated = /map_members = \^false/.test(body);
    match(body, /~skill_multi3\(/, 'glassblowing uses skill_multi3 make-x menu');
    requireText(c, file, /\[opheldu,glassblowingpipe\]\s*if \(last_useitem = molten_glass\)/, 'glassblowing pipe on molten glass');
    return c.objsWithParam('crafting_glass_struct').map(({ value }) => {
        const struct = required(c.index.structs.get(value), `glass struct ${value}`);
        const product = required(param(struct, 'product'), `${value}: product`);
        return recipe({
            id: `craft:${product}`, kind: 'craft', skill: 'crafting', level: paramInt(struct, 'levelrequire', 0),
            ui: 'make_x', menu_item: product,
            inputs: [['molten_glass', 1]], tools: ['glassblowingpipe'], outputs: [[product, 1]], gated, span: struct.span,
        });
    });
}

const LEATHER_THREAD_RUNS = 5;

function leather(c: Content): AliasRecipe[] {
    const file = 'scripts/skill_crafting/configs/leather/leather.dbrow';
    const script = 'scripts/skill_crafting/scripts/leather/leather.rs2';
    const ifaceFile = 'scripts/skill_crafting/interfaces/leather_crafting.if';
    requireText(c, script, /inv_total\(inv, thread\) < 1/, 'thread requirement');
    // Thread is used up, not kept: a counter deletes one reel after every fifth garment (`%thread_used > 4`).
    requireText(c, script, /%thread_used > 4\)\s*\{\s*inv_del\(inv, thread, 1\)/, 'one thread reel per five garments');
    const ifaceOptions = new Map<string, string>();
    for (const sec of parseSections(ifaceFile, c.index.text(ifaceFile))) {
        const opt = sec.props.get('option')?.[0];
        if (opt) ifaceOptions.set(sec.name, opt);
    }
    const leatherButtons = new Map<string, string>();
    for (const block of c.index.blocks(script).filter((b) => b.kind === 'if_button' && b.name.startsWith('leather_crafting:'))) {
        const m = /@craft_leather\((\w+),\s*1\)/.exec(c.code(block));
        if (!m) continue;
        const comName = block.name.slice('leather_crafting:'.length);
        leatherButtons.set(m[1]!, required(ifaceOptions.get(comName), `${ifaceFile}: missing option on ${comName}`));
    }
    const allRows = parseDbRows(file, c.index.text(file));
    const dhideMenus = new Set(
        allRows.filter((r) => r.table === 'dhide_interface_table').flatMap((r) => dbRequired(r, 'interface_items')),
    );
    return allRows.filter((row) => row.table === 'craft_leather_table').map((row) => {
        const [hide, count] = dbRequired(row, 'leather');
        const product = dbRequired(row, 'product')[0]!;
        let ui: RecipeUi = 'direct';
        let menuItem: string | null = null;
        let choiceLabel: string | null = null;
        if (dhideMenus.has(product)) {
            ui = 'make_x';
            menuItem = product;
        } else if (hide === 'leather') {
            ui = 'choice';
            choiceLabel = required(leatherButtons.get(product), `${script}: missing qty-1 button for ${product}`);
        } else if (hide !== 'hard_leather') {
            throw new Error(`${file}: unexpected leather input ${hide} on ${product}`);
        }
        return recipe({
            id: `craft:${product}`, kind: 'craft', skill: 'crafting', level: integer(dbRequired(row, 'levelrequired')[0]!, row.name),
            ui, menu_item: menuItem, choice_label: choiceLabel,
            inputs: [[hide!, integer(count!, row.name)]], tools: ['needle'], upkeep: [['thread', LEATHER_THREAD_RUNS]], outputs: [[product, 1]], gated: dbRequired(row, 'members')[0] === 'true', span: row.span,
        });
    });
}

function gems(c: Content): AliasRecipe[] {
    const file = 'scripts/skill_crafting/configs/gem/gem.dbrow';
    const script = 'scripts/skill_crafting/scripts/gem/uncut_gem.rs2';
    const crushed = match(c.index.text(script), /stat_random\(crafting[\s\S]*?inv_add\(inv, (\w+), 1\)/, 'crushed gem failure output')[1]!;
    return parseDbRows(file, c.index.text(file)).filter((row) => row.table === 'gem_cutting_table').map((row) => {
        const cutGem = dbRequired(row, 'cut_gem')[0]!;
        const rolls = dbField(row, 'success_rate') !== undefined;
        return recipe({
            id: `craft:${cutGem}`, kind: 'craft', skill: 'crafting', level: integer(dbRequired(row, 'level')[0]!, row.name),
            burnt: rolls ? crushed : null,
            inputs: [[dbRequired(row, 'uncut_gem')[0]!, 1]], tools: ['chisel'], outputs: [[cutGem, 1]], stat_roll: rolls, span: row.span,
        });
    });
}

/** The cooking scripts refuse a thorough karambwan until Tai Bwo Wannai Trio is complete (`%tbwt_tinsay` final reward). */
const COOKING_QUESTS = new Map([['tbwt_cooked_karambwan', 'tbwt']]);
/** The gnome stage-one dishes keep their mould, tin or tray inside the half-baked item; it comes back at the last stage. */
const HALF_BAKED = new Set(['half_baked_batta', 'half_baked_bowl', 'half_baked_crunchy']);

function cooking(c: Content): AliasRecipe[] {
    const file = 'scripts/skill_cooking/configs/cooking_source/cooking_generic.dbrow';
    const script = 'scripts/skill_cooking/scripts/cooking.rs2';
    requireText(c, script, /%tbwt_tinsay = \^tbwt_tinsay_claimed_final_reward/, 'thorough karambwan needs the Tai Bwo Wannai Trio reward');
    const karambwanLabel = match(
        c.index.text(script),
        /tbwt_cooked_karambwan,\s*[-\d]+,\s*[-\d]+,\s*\d+,\s*"(?:\\n)*([^"]+)"/,
        'thorough karambwan choice label',
    )[1]!;
    const rows: AliasRecipe[] = [];
    for (const row of parseDbRows(file, c.index.text(file)).filter((r) => r.table === 'cooking_generic')) {
        const cooked = dbRequired(row, 'cooked')[0]!;
        const uncooked = dbRequired(row, 'uncooked')[0]!;
        // A row that turns food into its own burnt form is a deliberate burn, not a way to get an item.
        if (cooked.startsWith('burnt_')) continue;
        if (cooked === 'null') continue; // the row only carries a refusal message (raw oomlie must be wrapped first)
        if (cooked === uncooked) continue; // a no-op self-loop (`tbwt_jogre_bones`), not a way to get an item
        if (cooked.startsWith('spoilt_')) continue; // the oven spoils an unfinished gnome dish
        const chance = dbField(row, 'successchance');
        const [low, high] = chance ? chance.map((v) => integer(v, row.name)) : [undefined, undefined];
        if (low === 0 && high === 0) continue; // always burns
        const burnt = dbField(row, 'burnt')?.[0];
        const range = (field: string) => (dbField(row, field)?.[0] ?? '').length > 0;
        const station: RecipeStation = range('cantcookmessage_fire') ? 'cooking_range' : range('cantcookmessage_range') ? 'cooking_fire' : 'cooking_surface';
        const additional = HALF_BAKED.has(cooked) ? undefined : dbField(row, 'additional')?.[0];
        // A range of 1..1 or one at 256 and above always succeeds, and a row whose burnt form is its product cannot burn.
        const rolls = !(low === 1 && high === 1) && burnt !== cooked && !(low !== undefined && low >= 256);
        const burntAlias = rolls && burnt && burnt !== 'null' ? burnt : null;
        const isThoroughKarambwan = cooked === 'tbwt_cooked_karambwan';
        rows.push(recipe({
            id: `cook:${cooked}:${uncooked}`, kind: 'cook', skill: 'cooking', level: integer(dbRequired(row, 'levelrequired')[0]!, row.name), station,
            burnt: burntAlias,
            ui: isThoroughKarambwan ? 'choice' : 'direct',
            choice_label: isThoroughKarambwan ? karambwanLabel : null,
            inputs: [[uncooked, 1]], outputs: [[cooked, 1]], returns: additional ? [[additional, 1]] : [], stat_roll: rolls, quest: COOKING_QUESTS.get(cooked) ?? null, span: row.span,
        }));
    }
    return rows;
}

function dough(c: Content): AliasRecipe[] {
    const rows: AliasRecipe[] = [];
    const file = 'scripts/skill_cooking/scripts/cooking_inv/scripts/dough/dough.rs2';
    const block = c.block(file, 'label', 'dough_interface');
    const body = c.code(block);
    const headerCall = match(body, /~p_choice4_header\(([^)]+)\)/, 'dough p_choice4_header')[1]!;
    const labelByCase = new Map<number, string>();
    for (const pair of headerCall.matchAll(/"([^"]+)",\s*(\d+)/g)) {
        labelByCase.set(integer(pair[2]!, file), pair[1]!);
    }
    const choices: { item: string; label: string }[] = [];
    for (const arm of body.matchAll(/case (\d+)\s*:[\s\S]*?\$choice = (\w+);/g)) {
        const idx = integer(arm[1]!, file);
        choices.push({ item: arm[2]!, label: required(labelByCase.get(idx), `${file}: missing label for case ${idx}`) });
    }
    if (choices.length !== 4) throw new Error(`${file}: dough_interface offers ${choices.length} doughs, expected 4`);
    match(body, /^\s*if ?\(inv_freespace\(inv\) < 1\)/m, 'dough needs a free slot before it deletes anything');
    match(body, /inv_del\(inv, pot_flour, 1\)/, 'dough consumes a pot of flour');
    match(body, /inv_add\(inv, pot_empty, 1\)/, 'dough returns the pot');
    for (const { alias: water } of c.objsWithParam('is_water_source')) {
        const empty = param(c.obj(water), 'next_obj_stage');
        for (const { item: choice, label } of choices) {
            rows.push(recipe({
                id: `combine:${choice}:${water}`, kind: 'combine', ui: 'choice', choice_label: label,
                inputs: [['pot_flour', 1], [water, 1]], outputs: [[choice, 1]], returns: [['pot_empty', 1], ...(empty ? [[empty, 1] as [string, number]] : [])], needs_free_slot: true, span: block.span,
            }));
        }
    }
    const pies = 'scripts/skill_cooking/scripts/cooking_inv/scripts/pies/pies.rs2';
    const shell = c.block(pies, 'label', 'make_pie_shell');
    match(c.code(shell), /inv_add\(inv, pie_shell, 1\)/, 'pie shell product');
    rows.push(recipe({ id: 'combine:pie_shell', kind: 'combine', inputs: [['pastry_dough', 1], ['piedish', 1]], outputs: [['pie_shell', 1]], span: shell.span }));
    match(c.code(c.block(pies, 'label', 'make_uncooked_pie')), /inv_del\(inv, pie_shell, 1\)/, 'uncooked pie consumes a shell');
    for (const { alias, value } of c.objsWithParam('uncooked_pie_struct')) {
        const struct = required(c.index.structs.get(value), `pie struct ${value}`);
        rows.push(recipe({ id: `combine:${param(struct, 'product')}:${alias}`, kind: 'combine', skill: 'cooking', level: paramInt(struct, 'levelrequired'), inputs: [['pie_shell', 1], [alias, 1]], outputs: [[required(param(struct, 'product'), `${value}: product`), 1]], span: struct.span }));
    }
    return rows;
}

function milling(c: Content): AliasRecipe[] {
    const file = 'scripts/general_use/scripts/windmills.rs2';
    const take = c.block(file, 'label', 'take_flour_bin');
    const body = c.code(take);
    match(body, /inv_del\(inv, pot_empty, 1\)[\s\S]*inv_add\(inv, pot_flour, 1\)/, 'flour bin fills an empty pot');
    const fill = c.code(c.block(file, 'label', 'hopper_fill'));
    match(fill, /last_useitem = grain[\s\S]*inv_del\(inv, grain, 1\)/, 'hopper takes grain');
    return [recipe({ id: 'mill:pot_flour', kind: 'mill', station: 'windmill', inputs: [['grain', 1], ['pot_empty', 1]], outputs: [['pot_flour', 1]], span: take.span })];
}

function harvests(c: Content): Omit<HarvestWire, 'free' | 'sites'>[] {
    const out: Omit<HarvestWire, 'free' | 'sites'>[] = [];
    const locIds = (aliases: string[], why: string) => aliases.map((alias) => c.locId(alias, why)).sort((a, b) => a - b);
    const locsInCategory = (category: string) => c.locsInCategory(category).map((section) => section.name);
    const fill = (id: string, held: string, product: string, locs: number[], span: Span, gated = false) => out.push({
        id, kind: 'container_fill', locs, npcs: [], op: null, held: c.id(held, id), consumes_held: true, outputs: [[c.id(product, id), 1]], members: gated || c.members(product), chance: null, source: spanRef(span),
    });
    const water = 'scripts/general_use/scripts/water_sources.rs2';
    const station = c.block(water, 'oplocu', '_watersource');
    const containers = match(c.code(station), /case ([\w, ]+) : @fill_container_water/, 'water source containers')[1]!.split(',').map((alias) => alias.trim());
    const waterLocs = locIds(locsInCategory('watersource'), 'watersource');
    for (const container of containers) {
        fill(`fill:${param(c.obj(container), 'next_obj_stage')}`, container, required(param(c.obj(container), 'next_obj_stage'), `${container}: next_obj_stage`), waterLocs, station.span);
    }
    const well = c.block(water, 'oplocu', '_well');
    const wellFill = c.block(water, 'label', 'fill_bucket_well');
    match(c.code(wellFill), /inv_del\(inv, bucket_empty, 1\)[\s\S]*inv_add\(inv, bucket_water, 1\)/, 'well fills a bucket');
    out.push({ id: 'fill:bucket_water:well', kind: 'container_fill', locs: locIds(locsInCategory('well'), 'well'), npcs: [], op: null, held: c.id('bucket_empty', 'well'), consumes_held: true, outputs: [[c.id('bucket_water', 'well'), 1]], members: false, chance: null, source: spanRef(well.span) });
    const sand = 'scripts/skill_crafting/scripts/glass/glass.rs2';
    const pit = c.block(sand, 'oplocu', '_sand_pit');
    const sandFill = c.code(c.block(sand, 'label', 'sand_fill'));
    match(sandFill, /inv_del\(inv, bucket_empty, 1\)[\s\S]*inv_add\(inv, bucket_sand, 1\)/, 'sand pit fills a bucket');
    fill('fill:bucket_sand', 'bucket_empty', 'bucket_sand', locIds(locsInCategory('sand_pit'), 'sand_pit'), pit.span, /map_members = \^false/.test(sandFill));
    const shear = c.block('scripts/general_use/scripts/shear_sheep.rs2', 'opnpcu', 'sheepunsheered');
    const shearCode = c.code(shear);
    match(shearCode, /last_useitem ! shears/, 'shears shear sheep');
    match(shearCode, /random\(4\) = 0\)/, 'one shearing attempt in four fails');
    out.push({ id: 'npc:wool', kind: 'npc_use', locs: [], npcs: locIdsNpc(c, ['sheepunsheered']), op: null, held: c.id('shears', 'shear'), consumes_held: false, outputs: [[c.id('wool', 'shear'), 1]], members: c.members('wool'), chance: [3, 4], source: spanRef(shear.span) });
    const milk = 'scripts/npc/scripts/cow_milking.rs2';
    requireText(c, milk, /inv_del\(inv, bucket_empty, 1\);\s*inv_add\(inv, bucket_milk, 1\)/, 'milking swaps a bucket');
    const cows = ['cow', 'cow2', 'cow_beef'].map((name) => c.block(milk, 'opnpcu', name));
    out.push({ id: 'npc:bucket_milk', kind: 'npc_use', locs: [], npcs: locIdsNpc(c, cows.map((block) => block.name)), op: null, held: c.id('bucket_empty', 'milk'), consumes_held: true, outputs: [[c.id('bucket_milk', 'milk'), 1]], members: c.members('bucket_milk'), chance: null, source: spanRef(cows[0]!.span) });
    const picks = 'scripts/general_use/scripts/pickables.rs2';
    for (const block of c.index.blocks(picks).filter((b) => b.kind === 'oploc2')) {
        const code = c.code(block);
        const floor = /~pickup_loc_floor\(loc_coord, (\w+),/.exec(code) ?? /inv_add\(inv, (\w+), 1\)/.exec(code);
        const item = required(floor, `${picks}: [oploc2,${block.name}] gives no item`)[1]!;
        const pickOp = required(c.loc(block.name).props.get('op2')?.[0], `${picks}: ${block.name} missing op2`);
        out.push({ id: `pick:${item}`, kind: 'loc_pick', locs: locIds([block.name], 'pickable'), npcs: [], op: pickOp, held: null, consumes_held: false, outputs: [[c.id(item, 'pick'), 1]], members: c.members(item), chance: null, source: spanRef(block.span) });
    }
    return out;
}

function locIdsNpc(c: Content, aliases: string[]): number[] {
    return aliases.map((alias) => required(c.index.packs.npc.get(alias), `unknown npc ${alias}`)).sort((a, b) => a - b);
}

/** Parses `[proc,in_tutorial_island]` zone bounds so tutorial-only fixtures are never offered as world production stations. */
function tutorialZoneFilter(c: Content): (x: number, z: number, plane: number) => boolean {
    const block = c.block('scripts/tutorial/scripts/util.rs2', 'proc', 'in_tutorial_island');
    const boxes = [...c.code(block).matchAll(/inzone\((\w+),\s*(\w+),\s*\$coord\)/g)].map((m) => ({
        lo: parseCoord(m[1]!, 'tutorial lo'),
        hi: parseCoord(m[2]!, 'tutorial hi'),
    }));
    if (boxes.length === 0) throw new Error('in_tutorial_island: no inzone bounds found');
    return (x, z, plane) => boxes.some(({ lo, hi }) =>
        plane >= lo.plane && plane <= hi.plane
        && (x >> 3) >= (lo.x >> 3) && (x >> 3) <= (hi.x >> 3)
        && (z >> 3) >= (lo.z >> 3) && (z >> 3) <= (hi.z >> 3),
    );
}

function stationLocDefs(c: Content): { station: PlaceableStation; locs: number[] }[] {
    const specs: { station: PlaceableStation; file: string; category: string; opSlot?: 'op1' | 'op2' }[] = [
        { station: 'furnace', file: SMELTING, category: 'smithing_furnace', opSlot: 'op2' },
        { station: 'anvil', file: 'scripts/skill_smithing/scripts/smithing/smithing.rs2', category: 'anvil' },
        { station: 'spinning_wheel', file: 'scripts/skill_crafting/scripts/spinning/spinning.rs2', category: 'spinning_wheel', opSlot: 'op2' },
        { station: 'potters_wheel', file: 'scripts/skill_crafting/scripts/pottery/pottery.rs2', category: 'potters_wheel' },
        { station: 'pottery_oven', file: 'scripts/skill_crafting/scripts/pottery/pottery.rs2', category: 'pottery_oven', opSlot: 'op1' },
        { station: 'cooking_range', file: 'scripts/skill_cooking/scripts/cooking.rs2', category: 'cooking_oven' },
        { station: 'cooking_fire', file: 'scripts/skill_cooking/scripts/cooking.rs2', category: 'cooking_fire' },
    ];
    return specs.map(({ station, file, category, opSlot }) => {
        const handler = c.code(c.block(file, 'oplocu', `_${category}`));
        // Quest-gated or special-purpose loc aliases guarded by `loc_type = <alias>` inside the category handler.
        const gated = new Set([...handler.matchAll(/\bloc_type\s*=\s*(\w+)/g)].map((m) => m[1]!));
        if (station === 'furnace') {
            for (const m of c.code(c.block(file, 'label', 'use_furnace')).matchAll(/\bloc_type\s*=\s*(\w+)/g)) gated.add(m[1]!);
        }
        const locs = c.categoryLocs(category, opSlot)
            .filter((sec) => !gated.has(sec.name))
            .map((sec) => c.locId(sec.name, station))
            .sort((a, b) => a - b);
        if (locs.length === 0) throw new Error(`${station}: no general-use locs in category ${category}`);
        return { station, locs };
    }).sort((a, b) => cmp(a.station, b.station));
}

type WindmillDraft = {
    controlLoc: number;
    hopper: SiteTile;
    bin: SiteTile;
    hopper_locs: number[];
    control_locs: number[];
    bin_locs: number[];
    control_op: string;
    bin_op: string;
    source: string;
};

function windmillDrafts(c: Content): WindmillDraft[] {
    const file = 'scripts/general_use/scripts/windmills.rs2';
    c.block(file, 'oplocu', 'hopper_full');
    c.block(file, 'oplocu', '_hopper_nonfull');
    c.block(file, 'oploc1', '_hoppercontrol');
    c.block(file, 'oploc1', 'millbase');
    c.block(file, 'oploc1', 'millbase_flour');
    const hopperLocs = [
        c.locId('hopper_full', file),
        ...c.locsInCategory('hopper_nonfull').map((sec) => c.locId(sec.name, file)),
    ].sort((a, b) => a - b);
    const binLocs = [c.locId('millbase', file), c.locId('millbase_flour', file)].sort((a, b) => a - b);
    const binOp = required(c.loc('millbase').props.get('op1')?.[0], 'millbase: missing op1');
    const controlOp = c.categoryOp('hoppercontrol', 'op1', file);
    const controls = c.locsInCategory('hoppercontrol');
    const controlLocs = controls.map((sec) => c.locId(sec.name, file)).sort((a, b) => a - b);
    if (controls.length === 0) throw new Error(`${file}: no hoppercontrol locs`);
    return controls.map((sec) => {
        const hopperCoord = parseCoord(required(param(sec, 'hopper_coord'), `${sec.name}: hopper_coord`), sec.name);
        const binCoord = parseCoord(required(param(sec, 'millbase_coord'), `${sec.name}: millbase_coord`), sec.name);
        return {
            controlLoc: c.locId(sec.name, file),
            hopper: [hopperCoord.x, hopperCoord.z, hopperCoord.plane],
            bin: [binCoord.x, binCoord.z, binCoord.plane],
            hopper_locs: hopperLocs,
            control_locs: controlLocs,
            bin_locs: binLocs,
            control_op: controlOp,
            bin_op: binOp,
            source: spanRef(sec.span),
        };
    });
}

/** Selling terms for every NPC-owned shop inv, so a recipe input can be priced beyond the 26 curated shops. */
function shopTerms(c: Content): Omit<ShopTermsWire, 'free'>[] {
    const defaults = new Map<string, number>();
    const paramsFile = 'scripts/shop/configs/shopkeeper.param';
    for (const section of parseSections(paramsFile, c.index.text(paramsFile))) {
        const fallback = section.props.get('default')?.[0];
        if (fallback !== undefined && /^-?\d+$/.test(fallback)) defaults.set(section.name, integer(fallback, section.name));
    }
    const invs = new Map<string, Section>();
    for (const file of walkContent(c.index.root, 'scripts', ['.inv'])) {
        for (const section of parseSections(file, c.index.text(file))) {
            if (section.props.has('stock1') && !invs.has(section.name)) invs.set(section.name, section);
        }
    }
    type Owner = { config: string; sell: number; buy: number; delta: number; span: Span };
    const owners = new Map<string, Owner[]>();
    for (const npc of c.index.npc.all()) {
        const inv = param(npc, 'owned_shop');
        if (!inv) continue;
        const read = (key: string) => paramInt(npc, key, required(defaults.get(key), `shopkeeper.param: no default for ${key}`));
        (owners.get(inv) ?? owners.set(inv, []).get(inv)!).push({ config: npc.name, sell: read('shop_sell_multiplier'), buy: read('shop_buy_multiplier'), delta: read('shop_delta'), span: npc.span });
    }
    const rows: Omit<ShopTermsWire, 'free'>[] = [];
    for (const [inv, keepers] of [...owners].sort(([a], [b]) => cmp(a, b))) {
        const stock = required(invs.get(inv), `${inv}: owned_shop names an inv without stock rows`);
        const first = keepers[0]!;
        for (const keeper of keepers) {
            if (keeper.sell !== first.sell || keeper.buy !== first.buy || keeper.delta !== first.delta) {
                throw new Error(`${inv}: keepers ${first.config} and ${keeper.config} disagree on shop terms`);
            }
        }
        rows.push({ inv, keepers: keepers.map((keeper) => keeper.config).sort(cmp), sell: first.sell, buy: first.buy, delta: first.delta, scope: stock.props.get('scope')?.[0] ?? '', allstock: stock.props.get('allstock')?.[0] === 'yes', source: spanRef(first.span) });
    }
    return rows;
}

function dedupZoneSites(locs: readonly number[], placements: ReadonlyMap<number, SiteTile[]>): SiteTile[] {
    const byZone = new Map<number, SiteTile>();
    for (const id of locs) {
        for (const tile of placements.get(id) ?? []) {
            const key = zoneIndex(tile[0], tile[1], tile[2]);
            const prev = byZone.get(key);
            if (!prev || cmpTile(tile, prev) < 0) byZone.set(key, tile);
        }
    }
    return [...byZone.values()].sort(cmpTile);
}

/**
 * Single pass over `.jm2` mapsquares: collects free-to-play loc/npc reachability (`GameMap.isFreeToPlay` checks level 0)
 * and world tile placements for every station, harvest and windmill control loc outside Tutorial Island.
 */
function scanWorldPlacements(
    c: Content,
    trackedLocs: ReadonlySet<number>,
    freeCheckLocs: ReadonlySet<number>,
    npcs: ReadonlySet<number>,
) {
    const csv = path.join(c.index.root, 'maps/free2play.csv');
    if (!fs.existsSync(csv)) throw new Error('recipes: maps/free2play.csv required file missing');
    const zones = parseFreeToPlayZones(fs.readFileSync(csv, 'utf8'));
    const inTutorial = tutorialZoneFilter(c);
    const freeLocs = new Set<number>();
    const freeNpcs = new Set<number>();
    const locSites = new Map<number, SiteTile[]>();
    const allLocs = new Set([...trackedLocs, ...freeCheckLocs]);
    const isFreeTile = (x: number, z: number) => zones.has(zoneIndex(x, z, 0));

    for (const map of placementMapFiles(c.index.root)) {
        const { mx, mz } = parseMapsquarePath(map);
        const text = fs.readFileSync(path.join(c.index.root, map), 'utf8');
        for (const placement of parseJm2LocPlacements(text, allLocs)) {
            const world = worldFromMapsquare(mx, mz, placement.lx, placement.lz, placement.plane);
            if (inTutorial(world.x, world.z, placement.plane)) continue;
            if (freeCheckLocs.has(placement.loc_id) && isFreeTile(world.x, world.z)) freeLocs.add(placement.loc_id);
            if (trackedLocs.has(placement.loc_id)) {
                (locSites.get(placement.loc_id) ?? locSites.set(placement.loc_id, []).get(placement.loc_id)!).push([world.x, world.z, placement.plane]);
            }
        }
        for (const placement of parseJm2NpcPlacements(text)) {
            if (!npcs.has(placement.npc_id)) continue;
            const world = worldFromMapsquare(mx, mz, placement.lx, placement.lz, placement.plane);
            if (!inTutorial(world.x, world.z, placement.plane) && isFreeTile(world.x, world.z)) freeNpcs.add(placement.npc_id);
        }
    }
    return {
        freeLocs,
        freeNpcs,
        freeZones: [...zones].filter((zone) => zone >>> 22 === 0).sort((a, b) => a - b),
        isFreeTile,
        locSites,
    };
}

export function extractRecipesFacts(content: string): RecipesFacts {
    const c = new Content(indexContent(content));
    const aliasRows = [
        ...smelting(c), ...smithing(c), ...fletching(c), ...spinning(c), ...pottery(c), ...jewellery(c), ...glassBlowing(c),
        ...leather(c), ...gems(c), ...cooking(c), ...dough(c), ...milling(c),
    ];
    const seen = new Set<string>();
    for (const row of aliasRows) {
        if (seen.has(row.id)) throw new Error(`recipe id ${row.id} defined twice`);
        seen.add(row.id);
    }
    const recipes = resolve(c, aliasRows).sort((a, b) => cmp(a.id, b.id));
    const harvestRows = harvests(c).sort((a, b) => cmp(a.id, b.id));
    const stationDefs = stationLocDefs(c);
    const millDrafts = windmillDrafts(c);
    const shopRows = shopTerms(c);
    const keeperIds = (row: { keepers: string[] }) => row.keepers.map((alias) => required(c.index.packs.npc.get(alias), `unknown npc ${alias}`));

    const harvestLocSet = new Set(harvestRows.flatMap((row) => row.locs));
    const trackedLocs = new Set([
        ...harvestLocSet,
        ...stationDefs.flatMap((row) => row.locs),
        ...millDrafts.map((row) => row.controlLoc),
    ]);
    const world = scanWorldPlacements(
        c,
        trackedLocs,
        harvestLocSet,
        new Set([...harvestRows.flatMap((row) => row.npcs), ...shopRows.flatMap(keeperIds)]),
    );

    const stations: StationFactsWire[] = stationDefs.map(({ station, locs }) => ({
        station,
        locs,
        sites: dedupZoneSites(locs, world.locSites),
    }));
    const windmills: WindmillWire[] = millDrafts.flatMap((draft) =>
        (world.locSites.get(draft.controlLoc) ?? []).map((controls): WindmillWire => ({
            hopper: draft.hopper,
            controls,
            bin: draft.bin,
            hopper_locs: draft.hopper_locs,
            control_locs: draft.control_locs,
            bin_locs: draft.bin_locs,
            control_op: draft.control_op,
            bin_op: draft.bin_op,
            free: world.isFreeTile(controls[0], controls[1]) && world.isFreeTile(draft.bin[0], draft.bin[1]),
            source: draft.source,
        })),
    ).sort((a, b) => cmpTile(a.controls, b.controls));

    return {
        recipes,
        harvests: harvestRows.map((row) => ({
            ...row,
            sites: dedupZoneSites(row.locs, world.locSites),
            free: row.locs.some((loc) => world.freeLocs.has(loc)) || row.npcs.some((npc) => world.freeNpcs.has(npc)),
        })),
        stations,
        windmills,
        shops: shopRows.map((row) => ({ ...row, free: keeperIds(row).some((npc) => world.freeNpcs.has(npc)) })),
        free_zones: world.freeZones,
    };
}
