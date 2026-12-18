import { proxy, runMachine } from '../../../shim/_kernel.js';
import { reader } from '../../../adapter/ClientAdapter.js';

const rows = () => globalThis.__rs2b0t_selected_facts('quest-statuses');

export const Quests = proxy('Quests', {
    all() {
        return rows().map((q) => ({
            name: q.name,
            status: q.status || 'unknown',
        }));
    },
    status(name) {
        const want = String(name).toLowerCase();
        const row = rows().find((q) => q && String(q.name).toLowerCase() === want);
        return row ? row.status || 'unknown' : 'unknown';
    },
    async journal(name) {
        const out = await runMachine('quest-progress', {
            quest: String(name),
            journal_only: true,
        });
        if (out.kind !== 'done' || out.value?.end !== 'done') return [];
        const lines = out.value.journal?.lines;
        return Array.isArray(lines) ? lines : [];
    },
    points() {
        return reader.varp(101);
    },
});
