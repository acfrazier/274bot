const m = new Map();
export const bus = {
    off(e, f) { m.get(e)?.delete(f); },
    on(e, f) { let s = m.get(e); if (!s) m.set(e, s = new Set()); s.add(f); return () => s.delete(f); },
    emit(e, p) { for (const f of m.get(e) ?? []) { try { f(p); } catch (err) { console.error(err); } } },
};
