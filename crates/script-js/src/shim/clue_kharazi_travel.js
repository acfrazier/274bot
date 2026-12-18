import { notImpl } from '../../../shim/_kernel.js';
import { AXES } from '../../acquisition/Tools.js';
import { LQ_ITEM } from '../quests/defs/legends/areas.js';
export const KHARAZI_CLUES = new Set([3532, 3534, 3536]);
export const MACHETE = LQ_ITEM.MACHETE, RADIMUS_NOTES = LQ_ITEM.MAP;
export const AXE_NAMES = AXES.map(a => a.name);
export const jungleAxe = () => { throw notImpl('kharazi.jungleAxe'); };
export const heldAxe = () => { throw notImpl('kharazi.heldAxe'); };
export const hasJungleMap = () => { throw notImpl('kharazi.hasJungleMap'); };
export const jungleKitMissing = () => { throw notImpl('kharazi.jungleKitMissing'); };
export const jungleKeepNames = () => [MACHETE, RADIMUS_NOTES, ...AXE_NAMES];
export async function walkAcrossKharazi() { throw notImpl('walkAcrossKharazi'); }
