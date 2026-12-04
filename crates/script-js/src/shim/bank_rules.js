export {
    parseBankStrategy,
    PERIODIC_BANK_SETTINGS,
    COMMON_BANK_LOOT,
    matchesCommonBankLoot,
    depositMatcher,
    depositAllExcept,
    shouldBankNow,
    isDisposableGatherJunk,
} from './Banking.js';

export { RANDOM_EVENT_CASKET_ID } from './Banking.js';

export function configuredLootNames(names) {
    return globalThis.__rs2b0t_periodic_bank_rules('configuredLootNames', names);
}
