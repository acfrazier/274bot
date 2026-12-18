import './ScriptRunner.js';
import { proxy } from '../shim/_kernel.js';

export const Scheduler = proxy('Scheduler', {
    get active() {
        return globalThis.__rs2b0t_script_runtime('activeContext');
    },
});
