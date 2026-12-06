use super::*;
/// The borrowing read surface over one `GameSnapshot` (the m8aq
/// `ReadContext`/`ReadApi`): every accessor returns the last rebuild's
/// view without allocating. The query DSL (`api::query`) builds on these
/// slices; `component`/`varp`/`world_tile` do a cheap scan/derivation.
/// Copy so settle outcomes can hand the same context back out of a watch.
#[derive(Clone, Copy)]
pub struct ReadContext<'a>(&'a GameSnapshot);

mod read_chat;
mod read_inventory;
mod read_state;
mod read_world;
