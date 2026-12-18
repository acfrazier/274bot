const RE = /\b(scimitar|longsword|sword|dagger|battleaxe|2h\b|two.handed|claws|whip|scythe|halberd|machete|abyssal|silverlight|excalibur|darklight)\b/i;
export const WEB_SLASH_KNIFE_NAME = 'Knife', WEB_SLASHED_NAME = 'Slashed web';
export const isContentKnifeName = n => !!n && /^knife$/i.test(n.trim());
export const isSlashWeaponName = n => { const s = n?.trim(); return !!s && !/^((bronze|iron|steel|black|mithril|adamant|rune|dragon)\s+)?knife$/i.test(s) && RE.test(s); };
export const recordsHaveSlashTool = (a, b = {}) => [...Object.entries(a), ...Object.entries(b)].some(([n, c]) => c > 0 && (isContentKnifeName(n) || isSlashWeaponName(n)));
export const isSlashWebTransport = (n, a) => /^slash$/i.test(a ?? '') && /web/i.test(n ?? '');
export const WEB_SLASH_SUCCESS = /you slash the web apart/i, WEB_SLASH_FAIL = /you fail to cut through it/i, WEB_SLASH_NO_BLADE = /only a sharp blade can cut through this sticky web/i;
export const classifyWebSlashChat = t => WEB_SLASH_SUCCESS.test(t) ? 'success' : WEB_SLASH_FAIL.test(t) ? 'fail' : WEB_SLASH_NO_BLADE.test(t) ? 'no_blade' : null;
