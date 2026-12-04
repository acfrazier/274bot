// The Staff of fire and every other selected staff that supplies fire runes.
// Rust names them and walks the pick (`materialize/bank_magic_v8.rs`).
const bankMagic = globalThis.__rs2b0t_bank_magic;

export const { NATURE_RUNE, FIRE_STAFF, FIRE_STAVES } = bankMagic('fireStaves');

export function pickFireStaff(has) {
    return bankMagic('pickFireStaff', FIRE_STAVES, has);
}
