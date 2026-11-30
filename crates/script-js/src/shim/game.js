// Our Game module. Reads the host-posted snapshot; unimplemented members
// throw `not impl` — never a fake value.
import { reader, actions } from '../../adapter/ClientAdapter.js';
import { Execution } from '../execution/Execution.js';
import { host, snap, notImpl, proxy, queue, optionalText, runMachine } from '../../shim/_kernel.js';

const COM_MODE_VARP = 43;
const RUN_VARP = 173;
export const RETALIATE_VARP = 172;
const MAGIC_TAB = 6;
export const PLAYER_FACE_BASE =
    globalThis.rustyscript.functions.__rs2b0t_player_face_base();

export function retaliateOnFromVarp(value) {
    return globalThis.rustyscript.functions.__rs2b0t_retaliate_on_from_varp(value);
}

export function facingPlayer(faceEntity) {
    return globalThis.rustyscript.functions.__rs2b0t_facing_player(Number(faceEntity));
}

const clientFacts = (kind, method, ...args) =>
    globalThis.__rs2b0t_selected_facts(kind, method, ...args);

/** The posted combat-tab style buttons, or null until the tab has loaded. */
function offeredCombatModes() {
    return clientFacts('client-adapter-reader', 'combatStyleLabels');
}

/** The isolate's registered Rust functions. */
function hostFn(name) {
    return globalThis.rustyscript.functions[name];
}

/**
 * One Rust call: the frozen `resolveCombatStyle` over the posted rows (the
 * style vocabulary, the duplicate-mode rule and the defensive fallback are
 * Rust's). `null` when the tab offers no usable row.
 */
function matchCombatRow(style) {
    return hostFn('__rs2b0t_combat_style_row')(String(style ?? ''));
}

function selectCombatMode(mode) {
    // One native decision: the posted style button for `mode`, else null.
    const btn = clientFacts('client-adapter-action', 'selectCombatMode', mode);
    return btn !== null && actions.ifButton(btn);
}

/**
 * One Rust call: the posted magic-tab component for `spell`, else -1, or
 * SPELL_UNMET when the shared spell-requirement core proves the cast's
 * requirements unmet (level, runes, worn item, members world).
 */
const SPELL_UNMET = -2;
function spellButtonComponent(spell) {
    return hostFn('__rs2b0t_spell_button_row')(String(spell ?? ''));
}

export const Game = new Proxy(
    {
        ingame() {
            return snap().ingame === true;
        },
        tile() {
            return snap().here || null;
        },
        tick() {
            return host().tick || 0;
        },
        inCombat() {
            return reader.inCombat();
        },
        animating() {
            return reader.selfAnim() !== -1;
        },
        runEnabled() {
            if (snap().run_enabled !== undefined) return snap().run_enabled === true;
            return reader.varp(RUN_VARP) === 1;
        },
        autoRetaliateOn() {
            return snap().retaliate_enabled === true;
        },
        myName() {
            return optionalText(snap().my_name);
        },
        combatMode() {
            return reader.varp(COM_MODE_VARP);
        },
        combatStyles() {
            return offeredCombatModes();
        },
        hasCombatStyle(style) {
            const row = matchCombatRow(style);
            if (!row) return false;
            return Game.combatMode() === row.mode;
        },
        combatStyleResolution(style) {
            const row = matchCombatRow(style);
            if (!row) return null;
            return { requested: style, effective: row.effective, mode: row.mode, label: row.label };
        },
        setCombatMode(mode) {
            return selectCombatMode(mode);
        },
        setCombatStyle(style) {
            if (typeof style === 'number') {
                if (!selectCombatMode(style)) {
                    throw notImpl('Game.setCombatStyle', 'ifButton failed');
                }
                return true;
            }
            if (!offeredCombatModes()) {
                throw notImpl('Game.setCombatStyle', 'combat_styles empty');
            }
            const row = matchCombatRow(style);
            if (!row) throw notImpl('Game.setCombatStyle', 'no matching row');
            if (!selectCombatMode(row.mode)) {
                throw notImpl('Game.setCombatStyle', 'ifButton failed');
            }
            return true;
        },
        setAutoRetaliate(on) {
            return actions.setRetaliate(on);
        },
        async openSideTab(tab) {
            if (reader.activeSideTab() === tab) return true;
            if (!actions.clickSideTab(tab)) return false;
            return Execution.delayUntil(() => reader.activeSideTab() === tab, 2000);
        },
        async castOnItem(spell, item) {
            if (!item) return false;
            const name = typeof item === 'string' ? item : item.name;
            if (!name) return false;
            // The magic tab's own component for this spell (one Rust read of
            // the posted rows); no row is the honest miss, never a silent
            // false and never a JS row scan.
            const component = spellButtonComponent(spell);
            if (component === SPELL_UNMET) return false;
            if (component < 0) throw notImpl('Game.castOnItem');
            const held = (snap().inv || []).some(
                (slot) =>
                    slot &&
                    slot.name &&
                    String(slot.name).toLowerCase() === String(name).toLowerCase() &&
                    slot.count > 0,
            );
            if (!held) return false;
            queue({
                op: 'use-widget-on',
                component_id: component,
                kind: 'held',
                target_name: name,
                x: 0,
                z: 0,
                level: 0,
                index: null,
            });
            return true;
        },
        async castOnLoc(spell, loc) {
            if (!loc) return false;
            // Same posted-row read as `castOnItem`.
            const component = spellButtonComponent(spell);
            if (component === SPELL_UNMET) return false;
            if (component < 0) throw notImpl('Game.castOnLoc');
            const tile = typeof loc.tile === 'function' ? loc.tile() : loc;
            queue({
                op: 'use-widget-on',
                component_id: component,
                kind: 'loc',
                target_name: loc.name ?? null,
                x: tile && typeof tile.x === 'number' ? tile.x : 0,
                z: tile && typeof tile.z === 'number' ? tile.z : 0,
                level: tile && typeof tile.level === 'number' ? tile.level : 0,
                index: null,
            });
            return true;
        },
        async teleport(name) {
            const out = await runMachine('teleport', { name: String(name ?? '') });
            if (out.kind === 'refused') throw notImpl('Game.teleport', out.reason);
            return out.kind === 'done' && out.value === true;
        },
        energy() {
            return typeof snap().run_energy === 'number' ? snap().run_energy : 0;
        },
        weight() {
            return typeof snap().weight === 'number' ? snap().weight : 0;
        },
        cameraYaw() {
            return typeof snap().camera_yaw === 'number' ? snap().camera_yaw : 0;
        },
        cameraPitch() {
            return typeof snap().camera_pitch === 'number' ? snap().camera_pitch : 0;
        },
        setCameraYaw(yaw) {
            queue({ op: 'set-camera-yaw', yaw: yaw | 0 });
            return true;
        },
        combatStyleMode() {
            return Game.combatMode();
        },
        sceneReady() {
            return snap().ingame === true && snap().scene_state === 2;
        },
        sceneState() {
            return typeof snap().scene_state === 'number' ? snap().scene_state : 0;
        },
        attackedByPlayer() {
            return snap().attacked_by_player === true;
        },
        async castOnNpc(spell, npc) {
            // The native machine looks the spell's posted component up and
            // starts the cast; an unknown spell or target is `false`.
            const out = await runMachine('cast-npc', {
                spell: String(spell ?? ''),
                index: npc?.index ?? -1,
            });
            return out.kind === 'done' && out.value === true;
        },
    },
    {
        get(target, prop) {
            if (typeof prop === 'symbol') return target[prop];
            if (prop in target) return target[prop];
            throw notImpl('Game.' + String(prop));
        },
    },
);
