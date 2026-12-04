// Gates, skill needs and the wilderness verdict are native, over the selected clue rows.
const requirements = globalThis.__rs2b0t_clue_requirements;

export function clueRequirements(id) {
    return requirements('requirements', id);
}

export function missingClueRequirements(id, state) {
    return requirements('missing', id, state);
}
