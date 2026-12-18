// Scene pathfinding is owned by 274bot's Rust navigator, not a JS BFS.
import { notImpl } from '../../../shim/_kernel.js';

export function localBfsPath() {
    throw notImpl('localBfsPath');
}
