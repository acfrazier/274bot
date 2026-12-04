// AgilityCourseBot keeps the authored instance state (`course`, `laps` and the
// private step index); the Rust helper implements the base methods and calls
// the instance's own `log`, `logResync` and `currentName`.
import { notImpl } from '../../shim/_kernel.js';
import { TaskBot } from './Bot.js';

const STEP = Symbol('AgilityCourseBot.step');

function agilityCourse(op, ...args) {
    const helper = globalThis.__rs2b0t_agility_course_bot;
    if (typeof helper !== 'function') {
        throw notImpl(`AgilityCourseBot.${op}`);
    }
    return helper(op, STEP, ...args);
}

export class AgilityCourseBot extends TaskBot {
    course = [];
    laps = 0;
    [STEP] = 0;

    currentName() {
        return agilityCourse('currentName', this);
    }

    courseNames() {
        return agilityCourse('courseNames', this);
    }

    advance() {
        agilityCourse('advance', this);
    }

    resyncTo(name) {
        return agilityCourse('resyncTo', this, name);
    }
}
