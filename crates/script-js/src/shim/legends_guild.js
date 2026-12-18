// Legends' Guild machete pickup is owned by native questing, not upstream JS quest defs.
import { notImpl } from '../../../../../shim/_kernel.js';

export async function takeMachete() {
    throw notImpl('takeMachete');
}
