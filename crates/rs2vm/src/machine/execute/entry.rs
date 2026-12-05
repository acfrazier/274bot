use super::*;
use crate::program::Script;

impl Exec<'_, '_> {
    pub(super) fn initial(&mut self, mut entry: Entry, site: Site) -> ExecResult<State> {
        let Some(script) = self.machine.program.script(entry.script) else {
            return Err(engine(site, "entry script does not exist").into());
        };
        self.charge(
            usize::from(script.int_locals) * std::mem::size_of::<Value>()
                + usize::from(script.string_locals) * std::mem::size_of::<Text>()
                + std::mem::size_of::<Frame>(),
            site,
        )?;
        let mut int_locals = vec![Value::Known(0); script.int_locals as usize];
        self.fill_int_args(&mut int_locals, &entry.ints, script, site)?;
        let mut string_locals = vec![Text::Lit("".into()); script.string_locals as usize];
        let entry_strings = std::mem::take(&mut entry.strings);
        self.fill_string_args(&mut string_locals, entry_strings, script, site)?;
        Ok(entry_state(
            &entry,
            int_locals,
            string_locals,
            self.machine.profile,
        ))
    }
    fn fill_int_args(
        &mut self,
        int_locals: &mut [Value],
        ints: &[Value],
        script: &Script,
        site: Site,
    ) -> ExecResult<()> {
        for n in 0..usize::from(script.int_args) {
            let value = if let Some(v) = ints.get(n) {
                *v
            } else {
                let index = u8::try_from(n).map_err(|_| {
                    unsupported(site, "entry argument index exceeds the bytecode header")
                })?;
                self.atom(Atom {
                    kind: AtomKind::Arg(index),
                    epoch: 0,
                    nth: 0,
                    site,
                    class: CondClass::Input,
                    bounds: (i32::MIN, i32::MAX),
                })?
            };
            let Some(local) = int_locals.get_mut(n) else {
                return Err(engine(site, "argument exceeds local count").into());
            };
            *local = value;
        }
        Ok(())
    }
    fn fill_string_args(
        &mut self,
        string_locals: &mut [Text],
        strings: Vec<Text>,
        script: &Script,
        site: Site,
    ) -> ExecResult<()> {
        let mut provided = strings.into_iter();
        for n in 0..usize::from(script.string_args) {
            let value = provided.next().unwrap_or(Text::Unknown(site));
            self.charge(value.bytes(), site)?;
            let Some(local) = string_locals.get_mut(n) else {
                return Err(engine(site, "string argument exceeds local count").into());
            };
            *local = value;
        }
        Ok(())
    }
}
fn entry_state(
    entry: &Entry,
    ints: Vec<Value>,
    strings: Vec<Text>,
    profile: EngineProfile,
) -> State {
    State {
        frames: vec![Frame {
            script: entry.script,
            pc: -1,
            ints,
            strings,
            called: None,
        }],
        ints: Vec::new(),
        strings: Vec::new(),
        player: entry.stand.map_or(
            PlayerPos::Rel {
                dx: 0,
                dlevel: 0,
                dz: 0,
            },
            PlayerPos::Tile,
        ),
        protected: entry.protected,
        active_loc: [entry.active_loc, None],
        active_npc: [None, None],
        loc_iter: None,
        npc_iter: None,
        vars: Vec::new(),
        world: WorldOverlay::with_profile(profile),
        modal: Modal::default(),
        layout: Layout::default(),
        ticks: Ticks::default(),
        epoch: 0,
        suspended: Suspension::No,
        ops: OpCount::default(),
        conds: Vec::new(),
        domains: domains::Domains::default(),
        effects: Vec::new(),
        trail: Vec::new(),
        reads: Vec::new(),
        forks: Vec::new(),
        transfers: TransferAudit::default(),
        world_reads_after_suspend: 0,
        population_epoch: 0,
        loops: Vec::new(),
        at: Site {
            script: entry.script,
            pc: 0,
        },
        forced_end: None,
    }
}
