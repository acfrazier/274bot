// 274bot's Rust nav owns scene walking and avoidZones; run the scoped walk directly.
export async function withSceneWalkGuard(_guard, walk) {
    return await walk();
}

export function walkAllowed() {
    return true;
}
