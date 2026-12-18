// Arrival geometry helpers for webwalk consumers.
function chebyshev(a, b) {
    return Math.max(Math.abs(a.x - b.x), Math.abs(a.z - b.z));
}

export function walkChebyshev(a, b) {
    const xz = chebyshev(a, b);
    return a.level === b.level ? xz : 1_000_000 + xz;
}

export function isArrived(me, dest, radius, probe) {
    if (me.level !== dest.level) return false;
    const dist = chebyshev(me, dest);
    if (dist > radius) return false;
    if (dist === 0) return true;
    if (probe.canReach(dest)) return true;
    if (probe.walkable(dest)) return false;
    return !probe.probeable(dest) || probe.canReachAdjacent(dest);
}
