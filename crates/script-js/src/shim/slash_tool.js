// Web-slashing weapon and chat classification helpers.
const SLASH_NAME_RE =
    /\b(scimitar|longsword|sword|dagger|battleaxe|2h\b|two.handed|claws|whip|scythe|halberd|machete|abyssal|silverlight|excalibur|darklight)\b/i;

export const WEB_SLASH_KNIFE_NAME = 'Knife';
export const WEB_SLASHED_NAME = 'Slashed web';

export function isSlashWeaponName(name) {
    if (!name) return false;
    const n = name.trim();
    if (!n || /^knife$/i.test(n)) return false;
    if (/^(bronze|iron|steel|black|mithril|adamant|rune|dragon)\s+knife$/i.test(n)) return false;
    return SLASH_NAME_RE.test(n);
}

export function isContentKnifeName(name) {
    return !!name && /^knife$/i.test(name.trim());
}

export function recordsHaveSlashTool(items, worn = {}) {
    for (const [name, count] of Object.entries(items)) {
        if (count > 0 && (isContentKnifeName(name) || isSlashWeaponName(name))) return true;
    }
    for (const [name, count] of Object.entries(worn)) {
        if (count > 0 && (isContentKnifeName(name) || isSlashWeaponName(name))) return true;
    }
    return false;
}

export function isSlashWebTransport(locName, action) {
    return /^slash$/i.test(action ?? '') && /web/i.test(locName ?? '');
}

export const WEB_SLASH_SUCCESS = /you slash the web apart/i;
export const WEB_SLASH_FAIL = /you fail to cut through it/i;
export const WEB_SLASH_NO_BLADE = /only a sharp blade can cut through this sticky web/i;

export function classifyWebSlashChat(text) {
    if (WEB_SLASH_SUCCESS.test(text)) return 'success';
    if (WEB_SLASH_FAIL.test(text)) return 'fail';
    if (WEB_SLASH_NO_BLADE.test(text)) return 'no_blade';
    return null;
}
