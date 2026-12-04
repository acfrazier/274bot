// ScriptRunner: `stop()` asks the native runtime to retire the run cleanly
// (`stopping`, then `finally` blocks, then teardown);
// `paintControls` advertises the host's Pause/Resume and Stop controls as
// paint buttons with fixed ids. The host owns their labels and commands;
// a click on them never returns to the script. The run context view
// (`ctx`) is built, cached per generation and read by the native runtime
// dispatcher; this shim keeps no state.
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
