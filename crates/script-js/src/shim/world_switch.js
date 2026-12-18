// World routing is not supported on 274bot; expose the honest disabled path.
let connectedWorld = () => null;
let controls;

export function bindArmourTrip(world, trip) {
    connectedWorld = world;
    controls = trip;
}

export const dragonArmourTrip = {
    world: () => null,
    status: () => controls?.status() ?? 'home',
    visit: () => controls?.visit() ?? false,
    returnHome: (success, reason) => controls?.returnHome(success, reason) ?? false,
    failureReason: () => controls?.failureReason(),
    clearFailure: () => controls?.clearFailure(),
};

export async function waitForWorldSwitch(prepare, signal, timeoutMs = 30_000) {
    const deadline = Date.now() + timeoutMs;
    while (!signal?.aborted) {
        if (prepare()) return true;
        if (Date.now() >= deadline) return false;
        await new Promise(resolve => setTimeout(resolve, 100));
    }
    return false;
}
