import { notImpl, runMachine } from '../../shim/_kernel.js';

export async function rideSpinningWheel(batch, initialCount, interrupted) {
    const out = await runMachine(
        'ride-spinning-wheel',
        { initialCount },
        {
            fibreCount: () => batch.fibreCount(),
            interrupted: () => interrupted(),
            recordSpun: (amount) => batch.recordSpun(amount),
        },
    );
    if (out.kind === 'refused') throw notImpl('rideSpinningWheel', out.reason);
}
