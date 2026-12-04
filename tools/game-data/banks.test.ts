import assert from 'node:assert/strict';
import { extractNpcBankAccesses } from './extractors/banks.ts';
for (const revision of [274, 289, 377]) {
    const content = process.env[`GAME_DATA_${revision}_CONTENT`];
    if (!content) continue;
    const { rows, refusals } = extractNpcBankAccesses(content);
    for (const alias of ['shilobanker', 'duel_fadli']) {
        const row = rows.find(candidate => candidate.alias === alias);
        assert.ok(row, `the selected ${revision} content admits the ${alias} bank handler`);
        assert.equal(row.op, 3);
        assert.equal(row.action, 'Bank');
        assert.equal(row.choose, null);
        assert.ok(!refusals.some(refusal => refusal.alias === alias && refusal.op === 3), `${alias} op3 is not refused`);
    }
    assert.ok(rows.find(row => row.alias === 'shilobanker')!.sources.some(source => source.file === 'scripts/interface_bank/scripts/banker.rs2'));
    assert.ok(rows.find(row => row.alias === 'duel_fadli')!.sources.some(source => source.file === 'scripts/minigames/game_duelarena/scripts/fadli.rs2'));
}
