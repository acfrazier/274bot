//! The Rust owner of the catalog hunting modules' tables and small rules
//! (`api/combat/hunting/{sites,logic,supply,guarded}.js` name-map here).
//!
//! - [`dragon_sites`]: the frozen dragon sites as a host coordinate table
//!   (content does not carry stands, safespots or gates).
//! - [`call`]: one typed local helper per frozen `logic.ts` / `guarded.ts`
//!   function and the supply reads (`escapeRunesFor`, `inCell`,
//!   `keyState`, `feePrepaid`). Bounded calculations over the caller's
//!   arguments and the isolate scene; nothing here sends an action.

mod combat;
mod loot;
mod rules;
mod sites;
mod supply;

pub use rules::call;
pub use sites::dragon_sites;
