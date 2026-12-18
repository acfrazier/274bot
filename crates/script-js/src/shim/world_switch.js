import { notImpl } from '../shim/_kernel.js';
export function bindArmourTrip() {}
export const dragonArmourTrip = { world: () => null, status: () => 'home', visit: () => false, returnHome: () => false, failureReason: () => undefined, clearFailure() {} };
export async function waitForWorldSwitch() { throw notImpl('waitForWorldSwitch'); }
