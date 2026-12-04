import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import {
    extractCookSurfaces,
    extractEquipmentNamesFacts,
    extractHerbFacts,
    extractMagicFacts,
    extractPrayerFacts,
    extractTalkKeyFacts,
    extractTeleportSpells,
    extractTrailFacts,
    extractTrioGiversFacts,
    revisions,
} from './generate.ts';

import { parsePack } from './extractors/common.ts';
import { extractQuestIdentityFacts } from './extractors/quests.ts';
import { extractQuestStartFacts } from './extractors/quest-starts.ts';
import { extractDialogueUiFacts } from './extractors/dialogue-ui.ts';
import { extractMeleeWeaponTiers } from './extractors/combat.ts';
import { extractDuelRuleButtons } from './extractors/duel.ts';
import './gather-catalog.test.ts';
import './extractors/prereq-steps.test.ts';
import './extractors/prereq-journal-keys.test.ts';
import './banks.test.ts';

const repoRoot = path.resolve(import.meta.dirname, '../..');
if (process.env.GAME_DATA_289_CONTENT) {
    const real289 = extractQuestIdentityFacts(process.env.GAME_DATA_289_CONTENT, 289);
    const hero = real289.rows.find((row) => row.id === 'hero');
    assert.ok(hero, 'the real 289 quest rows include Hero');
    assert.equal(hero.colour_authoritative, false, 'Hero keeps weak raw colour authority for the queued Grip reset');
    assert.ok(hero.completion_range, 'Hero has a full post-completion range');
    assert.ok(
        hero.completion_range.min <= 5 && hero.completion_range.max >= 5,
        'Hero ordinary range retains the queued Grip reset to 5',
    );
    assert.deepEqual(
        hero.completion_range_after_login,
        { min: 15, max: 15 },
        'Hero fresh-login range excludes the pre-completion Grip reset',
    );
}

// The real 377 selected corpus exercises the same source joins, never the
// 274/289 identity/count/coordinate pins. Optional only for legacy-only runs.
if (process.env.GAME_DATA_377_CONTENT) {
    const spec377 = revisions.find(spec => spec.revision === 377)!;
    const payload = JSON.parse(fs.readFileSync(spec377.output, 'utf8'));
    assert.equal(payload.revision, 377);
    assert.deepEqual(payload.prayers, extractPrayerFacts(spec377.content).prayers);
    // GAME_DATA_377_ENGINE selects the checkout at runtime; a static import would bind another corpus.
    const selectedObjectModule: { default: { load(dir: string): void; configs: Parameters<typeof extractTrailFacts>[1] } } = await import(pathToFileURL(path.join(spec377.engine, 'src/cache/config/ObjType.ts')).href);
    selectedObjectModule.default.load(path.join(spec377.engine, 'data/pack'));
    const decoded377Items = selectedObjectModule.default.configs;
    const selectedObjectIds = new Map(decoded377Items.map((item) => [item.debugname, item.id]));
    // The engine checkout is selected by GAME_DATA_377_ENGINE at runtime.
    const selectedInventoryModule: {
        default: {
            load(dir: string): void;
            getByName(name: string): { stockobj: Uint16Array | null; stockcount: Uint16Array | null; stockrate: Int32Array | null } | null;
        };
    } = await import(pathToFileURL(path.join(spec377.engine, 'src/cache/config/InvType.ts')).href);
    selectedInventoryModule.default.load(path.join(spec377.engine, 'data/pack'));
    for (const shop of payload.shops) {
        const packed = selectedInventoryModule.default.getByName(shop.inv);
        assert.ok(packed?.stockobj && packed.stockcount && packed.stockrate, `${shop.inv}: selected packed inventory is required`);
        const stock = Array.from(packed.stockobj, (id, index) => [id, packed.stockcount![index], packed.stockrate![index]]);
        // UpdateInvFullEncoder writes id + 1 as u16; 0xffff is an empty wire slot.
        for (const [id, count, rate] of stock) {
            if (id === 0xffff) assert.deepEqual([count, rate], [0, 0], `${shop.inv}: an absent stock slot has no count or rate`);
        }
        assert.deepEqual(
            shop.items.map((row: { obj: string; baseline: number; restockTicks: number }) =>
                [selectedObjectIds.get(row.obj), row.baseline, row.restockTicks]),
            stock.filter(([id]) => id !== 0xffff),
            `${shop.inv}: source stock must match the selected server inventory`,
        );
    }
    assert.deepEqual(payload.trails, extractTrailFacts(spec377.content, decoded377Items, 377));
    const overriddenChallenge = 'trail_clue_medium_anagram003_challenge';
    assert.equal(payload.trails.challenge_answers.find((row: { alias: string }) => row.alias === overriddenChallenge)?.answer, '40', '377 answer follows the actual decoded parameter override, not the earlier raw 32');
    const challengeItem = decoded377Items.find(item => item.debugname === overriddenChallenge)!;
    const answerParamId = parsePack(fs.readFileSync(path.join(spec377.content, 'pack/param.pack'), 'utf8')).get('trail_challenge_answer')!;
    const originalParams = challengeItem.params;
    try {
        challengeItem.params = new Map(originalParams);
        challengeItem.params.set(answerParamId, -1);
        assert.throws(() => extractTrailFacts(spec377.content, decoded377Items, 377), /decoded trail_challenge_answer does not match selected source params/, 'a mismatched decoded value cannot become a selected answer');
    } finally {
        challengeItem.params = originalParams;
    }
    assert.equal(payload.trails.rows.some((row: { access?: string }) => row.access !== undefined), false, '377 must not inherit the 289 constrained-clue annotation');
    assert.deepEqual(payload.talk_key, extractTalkKeyFacts(spec377.content, decoded377Items));
    assert.deepEqual(payload.trio_givers, extractTrioGiversFacts(spec377.content, 377));
    assert.deepEqual(payload.quest_identity, extractQuestIdentityFacts(spec377.content, 377));
    assert.deepEqual(payload.quest_starts, extractQuestStartFacts(spec377.content, payload.quest_identity.rows, 377));
    assert.deepEqual(payload.teleports, extractTeleportSpells(spec377.content, decoded377Items));
    const magic377 = extractMagicFacts(spec377.content, decoded377Items);
    assert.deepEqual(payload.spells, magic377.spells);
    assert.deepEqual(payload.staves, magic377.staves);
    assert.deepEqual(payload.herbs, extractHerbFacts(spec377.content, decoded377Items, 377).herbs);
    const equipment377 = extractEquipmentNamesFacts(payload.items, repoRoot, 377);
    assert.deepEqual(payload.equipment_names, JSON.parse(JSON.stringify(equipment377)), 'the wire omits undefined optional metadata');
    assert.deepEqual(payload.cook_surfaces, extractCookSurfaces(spec377.content, undefined, 377).facts);
    const aliases377 = new Map<number, string>();
    for (const item of payload.items) if (typeof item.alias === 'string') aliases377.set(item.id, item.alias);
    const tiers377 = extractMeleeWeaponTiers(spec377.content, payload.weapon_styles, aliases377, 377);
    assert.deepEqual(payload.melee_weapon_tiers, tiers377.rows);
    assert.ok(tiers377.unknown.length > 0 && payload.coverage.some((row: { family: string }) => row.family === 'melee_weapon_tiers'), 'unproved 377 melee gates need named UNKNOWN coverage');
    const ruleButtons377 = new Map(extractDuelRuleButtons(spec377.content, 377).map(row => [row.bit, row.component]));
    assert.deepEqual(payload.duel.rule_buttons, Array.from({ length: 14 }, (_, bit) => ruleButtons377.get(bit) ?? 0), 'absent selected rule handlers retain unavailable slots, not legacy components');
    assert.deepEqual(payload.duel.rule_buttons.flatMap((id: number, bit: number) => id === 0 ? [bit] : []), [2, 3, 11]);
    assert.throws(() => extractDialogueUiFacts(spec377.content), /quest completion does not open the authored quest scroll in both branches/, '377 must not weaken the single-common-root proof or select just one completion branch');
    for (const family of ['autocast', 'special', 'special_weapons', 'nurmof_essence', 'flour_six', 'dialogue_ui', 'combination_locks', 'server_ordered']) {
        assert.equal(family in payload, false, `${family}: no legacy facts may be substituted on 377`);
        assert.ok(payload.coverage.some((row: { family: string; status: string; reason: string }) => row.family === family && row.status === 'UNKNOWN' && row.reason.length > 0), `${family}: omitted family needs named UNKNOWN coverage`);
    }
}
