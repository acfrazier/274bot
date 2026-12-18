// Host-owned item display name lookup backed by SelectedGameData (`item-name`).
const selectedFacts = globalThis.__rs2b0t_selected_facts;
const placeholder = /^(?:null|unnamed|unknown(?: item)?|(?:obj|item)[ _#-]*\d+|#?\d+)$/i;

export function itemName(id, ...observed) {
    for (const value of observed) {
        const label = typeof value === 'string' ? value.trim() : '';
        if (label && !placeholder.test(label)) return label;
    }
    if (typeof selectedFacts === 'function') {
        const name = selectedFacts('item-name', id, 'display');
        if (typeof name === 'string' && name.length > 0) return name;
    }
    return `item ${id}`;
}
