export async function withSceneWalkGuard(_guard, walk) {
    return await walk();
}

export function walkAllowed() {
    return true;
}
