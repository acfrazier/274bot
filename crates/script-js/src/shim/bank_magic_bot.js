// BankMagicBot keeps its authored instance state (`bank`, `warningColor`) for
// the Alcher and Superheater subclasses. Rust decides every step of the async
// methods in the `bank_magic` machine (`compat/bank_magic.rs`) and the
// synchronous ones in `materialize/bank_magic_v8.rs`; the hooks below only
// forward to the existing bank, walking, equipment and execution operations.
import { notImpl, runMachine } from '../../shim/_kernel.js';
import { Navigator } from '../../event/webwalk/Navigator.js';
import { Bank } from '../bank/Bank.js';
import { openBankAccess } from '../bank/Banking.js';
import { nearestBankReachable } from '../bank/BankLocations.js';
import { TaskBot } from '../bot/Bot.js';
import { Equipment } from '../equipment/Equipment.js';
import { Execution } from '../execution/Execution.js';
import { Game } from '../game/Game.js';
import { Inventory } from '../inventory/Inventory.js';
import { Traversal } from '../walking/Traversal.js';
import { FIRE_STAVES } from './fireStaves.js';

const bankMagic = globalThis.__rs2b0t_bank_magic;
const BOOTH = bankMagic('booth');

// One machine run of an async method. A refusal is the honest miss and an
// abort a stopped script, which decides nothing further; a hook that threw
// rejects inside `runMachine`.
async function drive(args, hooks) {
    const out = await runMachine('bank_magic', args, hooks);
    if (out.kind === 'refused') throw notImpl('BankMagicBot.' + args.op, out.reason);
    if (out.kind === 'aborted') throw globalThis.__rs2b0t_make_script_aborted();
    return out.value;
}

export class BankMagicBot extends TaskBot {
    bank = null;
    warningColor = undefined;

    get bankAccess() {
        return bankMagic('bankAccess', this.bank, BOOTH);
    }

    async resolveBank() {
        let found = null;
        return drive(
            { op: 'resolve_bank' },
            {
                log: (message) => {
                    this.log(message);
                },
                status: (status) => {
                    this.setStatus(status, this.warningColor);
                },
                finish: (reason) => {
                    this.requestFinish(reason);
                },
                here: () => Game.tile(),
                findBank: async (here) => (found = await nearestBankReachable(here, Navigator)),
                adopt: () => {
                    this.bank = found;
                },
                access: () => ({ name: this.bankAccess.name, op: this.bankAccess.op }),
                walk: (radius, attempts, timeoutMs) =>
                    Traversal.walkResilient(found.tile, {
                        radius,
                        attempts,
                        timeoutMs,
                        log: (message) => this.log(`  ${message}`),
                    }),
            },
        );
    }

    openResolvedBank() {
        return openBankAccess(this.bank, BOOTH, (message) => this.log(`  ${message}`));
    }

    async bankTrulyOutOf(...names) {
        return drive(
            { op: 'bank_truly_out_of', names },
            {
                waitReady: (timeoutMs) => Bank.waitReady(timeoutMs),
                bankCount: (name) => Bank.count(name),
            },
        );
    }

    async closeBankToEquip(item) {
        return drive(
            { op: 'close_bank_to_equip', item },
            {
                log: (message) => {
                    this.log(message);
                },
                close: () => Bank.close(),
                waitWieldable: (name, timeoutMs) =>
                    Execution.delayUntil(
                        () => bankMagic('wieldReady', Bank, Inventory, name),
                        timeoutMs,
                    ),
            },
        );
    }

    fireStaffTask(useFireRunes, mustYield = () => false) {
        return {
            validate: () =>
                bankMagic('fireStaffValidate', FIRE_STAVES, mustYield, useFireRunes, Equipment),
            execute: () => this.equipFireStaff(mustYield),
        };
    }

    async equipFireStaff(mustYield) {
        await drive(
            { op: 'equip_fire_staff' },
            {
                log: (message) => {
                    this.log(message);
                },
                status: (status) => {
                    this.setStatus(status, this.warningColor);
                },
                finish: (reason) => {
                    this.requestFinish(reason);
                },
                openBank: () => this.openBank(),
                mustYield: () => mustYield(),
                invUsed: () => Inventory.used(),
                invCount: (name) => Inventory.count(name),
                bankCount: (name) => Bank.count(name),
                depositAll: () => Bank.depositAllMatching(() => true),
                withdrawOne: (name) => Bank.withdrawX(name, 1),
                bankOut: (names) => this.bankTrulyOutOf(...names),
                closeToEquip: (item) => this.closeBankToEquip(item),
                equip: (name) => Equipment.equip(name),
            },
        );
    }
}
