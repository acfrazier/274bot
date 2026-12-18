import { HOST_CONTROLS } from '../shim/_kernel.js';

const runtime = (operation, ...args) => globalThis.__rs2b0t_script_runtime(operation, ...args);

export const ScriptRunner = {
    get state() {
        return runtime('state');
    },
    get meta() {
        return runtime('meta');
    },
    get ctx() {
        return runtime('contextView');
    },
    pause() {
        runtime('pause');
    },
    resume() {
        runtime('resume');
    },
    stop(reason) {
        runtime('requestStop', reason);
    },
    paintControls(p) {
        p.buttons(HOST_CONTROLS);
    },
};
