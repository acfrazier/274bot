import { SettingsStore } from '../../runtime/Settings.js';

export const SETTINGS = { mode: { type: 'string', default: 'default' } };

// upgrade_test.py reads this single literal; the probe seeds and reports it.
export const SENTINEL = '  release:031  ';

export default class UpgradeProbe extends LoopingBot {
    onStart() {
        const mode = this.settings.str('mode', 'default');
        const raw = SettingsStore.saved('UpgradeProbe', 'sentinel');
        this.log(`UPGRADE_READ mode=${mode} raw=${JSON.stringify(raw)}`);
        if (mode === 'seed') SettingsStore.save('UpgradeProbe', 'sentinel', SENTINEL);
    }
    loop() { }
}
