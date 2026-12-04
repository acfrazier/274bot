// HuntingBot and Parked retain their authored instance state. The Rust
// helper implements the base methods and hands frame work to the existing
// XP, PaintFrame, and paintLogic adapters.
import { notImpl } from '../../../shim/_kernel.js';
import { reader } from '../../../adapter/ClientAdapter.js';
import { COMBAT_SKILLS, XpTracker, paintLevels } from '../../../paint/jive.js';
import { wrapText } from '../../../paint/paintLogic.js';
import { TaskBot } from '../../bot/Bot.js';
import { Execution } from '../../execution/Execution.js';
import { Skills } from '../../skills/Skills.js';

function huntShell(op, ...args) {
    const helper = globalThis.__rs2b0t_hunt_shell;
    if (typeof helper !== 'function') {
        throw notImpl(`HuntingBot.${op}`);
    }
    return helper(op, ...args);
}

export class Parked {
    constructor(bot) {
        this.bot = bot;
    }

    validate() {
        return huntShell('parkedValidate', this.bot);
    }

    async execute() {
        await huntShell('parkedExecute', Execution);
    }
}

export class HuntingBot extends TaskBot {
    status = 'starting';
    startedAt = Date.now();
    xp = new XpTracker(COMBAT_SKILLS, Skills);
    killsTotal = 0;
    bankTrips = 0;
    looted = 0;
    lootCounts = new Map();
    safespotIdx = 0;
    parked = false;
    parkReason = '';
    died = false;
    targetIdx = null;

    bankEmpty = false;
    supplyEmpty = false;

    beginHunt() {
        return huntShell('beginHunt', this, Date.now());
    }

    setStatus(status) {
        return huntShell('setStatus', this, status);
    }

    parkFor(reason) {
        return huntShell('parkFor', this, reason);
    }

    safespotIndex() {
        return huntShell('safespotIndex', this);
    }

    setSafespotIndex(index) {
        return huntShell('setSafespotIndex', this, index);
    }

    countKill() {
        return huntShell('countKill', this);
    }

    countBankTrip() {
        return huntShell('countBankTrip', this);
    }

    countLoot(name) {
        return huntShell('countLoot', this, name);
    }

    recordTrip(food, supplies, foodName, route) {
        return huntShell('recordTrip', this, food, supplies, foodName, route);
    }

    bankKnownEmpty() {
        return huntShell('bankKnownEmpty', this);
    }

    supplyKnownEmpty() {
        return huntShell('supplyKnownEmpty', this);
    }

    outlineTarget(ctx) {
        return huntShell('outlineTarget', this, ctx, reader);
    }

    paintLevels(p, mins) {
        return huntShell('paintLevels', this, p, mins, paintLevels);
    }

    paintLoot(p, ...extra) {
        return huntShell('paintLoot', this, p, extra);
    }

    paintParkReason(p, extraRows = 0) {
        return huntShell('paintParkReason', this, p, extraRows, wrapText);
    }
}
