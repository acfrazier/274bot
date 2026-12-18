import { notImpl } from '../shim/_kernel.js';
import { SettingsStore } from './Settings.js';

const NAMESPACE = 'desktopStorage';

function storage() {
    return {
        getItem: (key) => SettingsStore.saved(NAMESPACE, key) ?? null,
        setItem: (key, value) => SettingsStore.save(NAMESPACE, key, value),
        removeItem() {
            throw notImpl('desktopStorage.removeItem');
        },
        keys() {
            throw notImpl('desktopStorage.keys');
        },
        compareAndSet() {
            throw notImpl('desktopStorage.compareAndSet');
        },
        subscribe() {
            throw notImpl('desktopStorage.subscribe');
        },
    };
}

export const desktopStorage = storage();
