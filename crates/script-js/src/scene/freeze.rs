/// The two reasons a task's clocks stand still: the host paused it, or a
/// hold froze it.
#[derive(Clone, Copy)]
pub(crate) struct Freeze {
    pub(crate) paused: bool,
    pub(crate) held: bool,
}
