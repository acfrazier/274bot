use super::*;

impl State {
    pub(super) fn owned_bytes(&self) -> usize {
        self.frames_owned()
            + self.stacks_owned()
            + self.vars_owned()
            + self.conditions_owned()
            + self.effects_owned()
            + self.records_owned()
            + self.overlay_owned()
            + self.iterators_owned()
    }
    fn frames_owned(&self) -> usize {
        self.frames.capacity() * std::mem::size_of::<Frame>()
            + self
                .frames
                .iter()
                .map(|f| {
                    f.ints.capacity() * std::mem::size_of::<Value>()
                        + f.strings.capacity() * std::mem::size_of::<Text>()
                        + f.strings.iter().map(Text::bytes).sum::<usize>()
                })
                .sum::<usize>()
    }
    fn stacks_owned(&self) -> usize {
        self.ints.capacity() * std::mem::size_of::<Value>()
            + self.strings.capacity() * std::mem::size_of::<Text>()
            + self.strings.iter().map(Text::bytes).sum::<usize>()
    }
    fn vars_owned(&self) -> usize {
        self.vars.capacity() * std::mem::size_of::<(VarpId, Stored)>()
            + self
                .vars
                .iter()
                .map(|(_, v)| match v {
                    Stored::Str(t) => t.bytes(),
                    _ => 0,
                })
                .sum::<usize>()
    }
    fn conditions_owned(&self) -> usize {
        self.conds.capacity() * std::mem::size_of::<Cond>()
            + self.conds.iter().map(|c| c.pred.bytes()).sum::<usize>()
    }
    fn effects_owned(&self) -> usize {
        self.effects.capacity() * std::mem::size_of::<EffectRecord>()
            + self.effects.iter().map(|e| e.effect.bytes()).sum::<usize>()
    }
    fn records_owned(&self) -> usize {
        self.trail.capacity() * std::mem::size_of::<(u32, u16)>()
            + self.reads.capacity() * std::mem::size_of::<(Site, u32)>()
            + self.forks.capacity() * std::mem::size_of::<(Vec<Site>, u32)>()
            + self
                .forks
                .iter()
                .map(|(c, _)| c.capacity() * std::mem::size_of::<Site>())
                .sum::<usize>()
    }
    fn overlay_owned(&self) -> usize {
        self.domains.bytes() + self.world.owned_bytes()
    }
    fn iterators_owned(&self) -> usize {
        self.loc_iter
            .as_ref()
            .map_or(0, |i| i.items.capacity() * std::mem::size_of::<LocObj>())
            + self.loops.capacity() * std::mem::size_of::<LoopVisit>()
            + self
                .loops
                .iter()
                .map(|l| std::mem::size_of::<State>() + l.baseline.owned_bytes())
                .sum::<usize>()
    }
}
impl Text {
    pub(super) fn bytes(&self) -> usize {
        match self {
            Self::Lit(s) => s.len(),
            Self::Unknown(_) => 0,
        }
    }
}
impl Pred {
    pub(super) fn bytes(&self) -> usize {
        match self {
            Self::In { set, .. } => std::mem::size_of_val(set.as_ref()),
            _ => 0,
        }
    }
}
impl Effect {
    fn bytes(&self) -> usize {
        match self {
            Self::Message { text } => text.bytes(),
            Self::VarWrite {
                value: Stored::Str(t),
                ..
            } => t.bytes(),
            _ => 0,
        }
    }
}
