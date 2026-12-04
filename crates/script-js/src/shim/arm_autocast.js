import { Equipment } from '../equipment/Equipment.js';
import { Autocast } from '../magic/Autocast.js';
import { notImpl, runMachine } from '../../shim/_kernel.js';

function startSyncMachine(family, args, hooks) {
    const started = globalThis.__rs2b0t_machine_start(family, args, hooks);
    const out =
        started.kind === 'running'
            ? globalThis.__rs2b0t_machine_take(started.handle)
            : started;
    if (!out) throw new Error('synchronous ArmAutocast machine did not settle');
    if (out.kind === 'failed') throw out.error;
    if (out.kind === 'aborted') throw globalThis.__rs2b0t_make_script_aborted();
    if (out.kind === 'refused') throw notImpl('ArmAutocast: ' + out.reason);
    if (out.kind !== 'done') throw new Error('unexpected synchronous ArmAutocast machine result');
    return out.value;
}

export class ArmAutocast {
    #state = { failures: 0, retry_at_ms: 0 };

    constructor(bot, options) {
        this.bot = bot;
        this.options = options;
        this.label = options.label;
    }

    #hooks() {
        return {
            enabled: () => this.options.enabled?.(),
            armed: () => Autocast.armed(),
            castsLeft: () => this.options.castsLeft(),
            staffTabAttached: () => Autocast.staffTabAttached(),
            staff: () => this.options.staff?.(),
            containsStaff: (staff) => Equipment.contains(staff),
            warning: (spell) => this.options.warning?.(spell),
            spell: () => this.options.spell(),
            log: (message) => this.bot.log(message),
            commitState: (state) => {
                this.#state = state;
            },
        };
    }

    validate() {
        return startSyncMachine(
            'arm_autocast_task',
            { operation: 'validate', state: this.#state },
            this.#hooks(),
        );
    }

    async execute() {
        const spell = this.options.spell();
        this.bot.setStatus(`arming autocast: ${spell}`);
        const success = await Autocast.arm(spell, (message) => this.bot.log(message));
        const out = await runMachine(
            'arm_autocast_task',
            { operation: 'record', state: this.#state, success, spell },
            this.#hooks(),
        );
        if (out.kind === 'aborted') throw globalThis.__rs2b0t_make_script_aborted();
        if (out.kind === 'refused') throw notImpl('ArmAutocast: ' + out.reason);
        if (out.kind === 'done') this.#state = out.value;
    }
}
