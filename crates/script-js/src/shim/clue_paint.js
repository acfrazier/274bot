function cluePaintRows() {
    const fn = globalThis.__rs2b0t_clue_paint;
    return typeof fn === 'function' ? fn() : [];
}

export function paintClueProgress(p, idle = 'no clue in progress') {
    const rows = cluePaintRows();
    if (!Array.isArray(rows) || rows.length === 0) {
        p.text(String(idle));
        return;
    }
    for (const row of rows) {
        if (row && typeof row.text === 'string') p.text(row.text);
    }
}
