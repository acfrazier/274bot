//! In-process rendezvous for scripts that run on several accounts of one
//! `Play`. One leaf [`Mutex`] guards every team; it is never held across I/O
//! or while a slot lock is taken. A solo slot never reaches it: the host skips
//! the hub until the slot's first [`TeamOp::Join`].
//!
//! A team is keyed by its normalized roster. Roles are 1-based positions in
//! that sorted roster and never change; leadership moves between the
//! [`MemberState::Active`] members only.
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Most members in one roster.
pub const MAX_MEMBERS: usize = 8;
/// Longest account name or signal kind, in characters.
pub const MAX_NAME_CHARS: usize = 32;
/// Most signal kinds one member, and the team scope, may hold.
pub const MAX_KINDS: usize = 16;
/// Longest string value, in bytes.
pub const MAX_STR_BYTES: usize = 64;
/// Most fields in a record value.
pub const MAX_FIELDS: usize = 8;

/// What a member is doing for the rest of its team.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberState {
    /// Running and in game, including while parked in a native await.
    Active,
    /// Paused, held by the guardian, or not in game; its signals are kept.
    Suspended,
    /// Stopped, errored, left, or dropped; its signals are cleared.
    Absent,
}

/// One flat field of a record signal.
#[derive(Debug, Clone, PartialEq)]
pub enum Primitive {
    Bool(bool),
    Number(f64),
    Str(String),
}

/// A bounded signal value. Writing `Nil` clears the kind.
#[derive(Debug, Clone, PartialEq)]
pub enum SignalValue {
    Nil,
    Bool(bool),
    Number(f64),
    Str(String),
    Record(Vec<(String, Primitive)>),
}

/// Whose signal this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalScope {
    /// Owned by the writer; cleared when the writer goes [`MemberState::Absent`].
    Member,
    /// Shared by the team; cleared when its writer goes absent unless latched.
    Team,
}

/// A team write queued by a script. Public script rows cannot forge it.
#[derive(Debug, Clone, PartialEq)]
pub enum TeamOp {
    /// Join (or move to) the team of this roster.
    Join { roster: Vec<String> },
    /// Leave the team.
    Leave,
    /// Hand the lead to the next active member.
    Lead,
    /// Publish a signal.
    Signal {
        kind: String,
        value: SignalValue,
        scope: SignalScope,
        /// A latched team signal outlives its writer and stays until every
        /// member is absent.
        latch: bool,
    },
}

/// Why a team write was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeamError {
    EmptyRoster,
    TooManyMembers,
    NameTooLong,
    /// The joining account is not in its own roster.
    NotInRoster,
    /// The account has not joined a team.
    NotJoined,
    BadKind,
    BadValue,
    TooManyKinds,
    /// Only team signals can latch.
    LatchOnMember,
}

impl std::fmt::Display for TeamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::EmptyRoster => "team roster is empty",
            Self::TooManyMembers => "team roster has more than 8 members",
            Self::NameTooLong => "team member name is longer than 32 characters",
            Self::NotInRoster => "account is not in the team roster",
            Self::NotJoined => "account has not joined a team",
            Self::BadKind => "signal kind is empty or longer than 32 characters",
            Self::BadValue => "signal value is out of bounds",
            Self::TooManyKinds => "team already holds 16 signal kinds",
            Self::LatchOnMember => "only team signals can latch",
        })
    }
}

/// A validated join and where the joiner stands in its roster.
#[derive(Debug, Clone, PartialEq)]
pub struct JoinPlan {
    pub op: TeamOp,
    /// The joiner's 1-based role; `None` when the joiner's name is not known.
    pub role: Option<u8>,
    /// Members in the normalized roster.
    pub size: u8,
}

impl TeamOp {
    /// Validate a join to the team of `raw`, the way the hub will apply it.
    /// A known `account` must be in the roster.
    pub fn join(raw: &[String], account: Option<&str>) -> Result<JoinPlan, TeamError> {
        let roster = normalize_roster(raw)?;
        let role = match account.map(canonical_account_name) {
            Some(account) => {
                let index = roster
                    .iter()
                    .position(|name| *name == account)
                    .ok_or(TeamError::NotInRoster)?;
                Some(u8::try_from(index + 1).unwrap_or(u8::MAX))
            }
            None => None,
        };
        Ok(JoinPlan {
            role,
            size: u8::try_from(roster.len()).unwrap_or(u8::MAX),
            op: Self::Join { roster },
        })
    }

    /// Validate a signal write the way the hub will apply it.
    pub fn signal(
        kind: String,
        value: SignalValue,
        scope: SignalScope,
        latch: bool,
    ) -> Result<Self, TeamError> {
        check_signal(&kind, &value, scope, latch)?;
        Ok(Self::Signal {
            kind,
            value,
            scope,
            latch,
        })
    }
}

/// One roster member as a reader sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct MemberView {
    pub name: String,
    pub state: MemberState,
}

/// One live signal as a reader sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct SignalView {
    pub kind: String,
    /// The writer's role for a member signal; `None` for a team signal.
    pub owner: Option<u8>,
    pub latched: bool,
    pub value: SignalValue,
}

/// The read projection of one member's team, borrowed into the native facts.
#[derive(Debug, Clone, PartialEq)]
pub struct TeamSnapshot {
    /// This member's 1-based role in the roster.
    pub role: u8,
    /// The leader's role; `None` when no member is active.
    pub leader: Option<u8>,
    /// Roster order: `members[role - 1]`.
    pub members: Vec<MemberView>,
    pub signals: Vec<SignalView>,
}

impl TeamSnapshot {
    /// The live signal of `kind`: the member `owner` wrote, or the team's
    /// when `owner` is `None`.
    pub fn signal(&self, kind: &str, owner: Option<u8>) -> Option<&SignalValue> {
        self.signals
            .iter()
            .find(|signal| signal.kind == kind && signal.owner == owner)
            .map(|signal| &signal.value)
    }
}

struct Entry {
    kind: String,
    value: SignalValue,
    /// Roster index of the writer.
    writer: usize,
    latched: bool,
}

struct Team {
    names: Vec<String>,
    states: Vec<MemberState>,
    /// Roster index where the election starts; the first active member at or
    /// after it, wrapping, leads. Zero elects the lowest active index, and a
    /// member suspending or resuming never moves an active leader.
    lead_anchor: usize,
    member_signals: Vec<Entry>,
    team_signals: Vec<Entry>,
}

#[derive(Default)]
struct HubState {
    teams: HashMap<Vec<String>, Team>,
    /// Account to the key of the team it belongs to.
    home: HashMap<String, Vec<String>>,
    /// Monotonic counter bumped whenever team membership changes.
    generation: u64,
}

/// Shared by every slot of one `Play`.
#[derive(Default)]
pub struct TeamHub {
    state: Mutex<HubState>,
}

/// The one spelling of an account name the hub and its callers agree on.
/// Lowercases, and folds `_` into a space because RS2 base-37 names do not tell
/// them apart (`kq_1` is displayed as `Kq 1`); runs of separators collapse and
/// the ends are trimmed.
pub fn canonical_account_name(raw: &str) -> String {
    let spaced = raw.to_lowercase().replace('_', " ");
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Canonicalize each name, drop blanks and duplicates, and sort: the roster key.
pub fn normalize_roster(raw: &[String]) -> Result<Vec<String>, TeamError> {
    let mut names: Vec<String> = raw
        .iter()
        .map(|name| canonical_account_name(name))
        .filter(|name| !name.is_empty())
        .collect();
    names.sort_unstable();
    names.dedup();
    if names.is_empty() {
        return Err(TeamError::EmptyRoster);
    }
    if names.len() > MAX_MEMBERS {
        return Err(TeamError::TooManyMembers);
    }
    if names
        .iter()
        .any(|name| name.chars().count() > MAX_NAME_CHARS)
    {
        return Err(TeamError::NameTooLong);
    }
    Ok(names)
}

fn str_ok(text: &str) -> bool {
    text.len() <= MAX_STR_BYTES
}

fn kind_ok(kind: &str) -> bool {
    !kind.is_empty() && kind.chars().count() <= MAX_NAME_CHARS
}

fn primitive_ok(field: &Primitive) -> bool {
    match field {
        Primitive::Bool(_) => true,
        Primitive::Number(number) => number.is_finite(),
        Primitive::Str(text) => str_ok(text),
    }
}

fn record_ok(fields: &[(String, Primitive)]) -> bool {
    let mut keys: Vec<&str> = fields.iter().map(|(key, _)| key.as_str()).collect();
    keys.sort_unstable();
    fields.len() <= MAX_FIELDS
        && keys.windows(2).all(|pair| pair[0] != pair[1])
        && fields
            .iter()
            .all(|(key, field)| kind_ok(key) && primitive_ok(field))
}

fn check_value(value: &SignalValue) -> Result<(), TeamError> {
    let ok = match value {
        SignalValue::Nil | SignalValue::Bool(_) => true,
        SignalValue::Number(number) => number.is_finite(),
        SignalValue::Str(text) => str_ok(text),
        SignalValue::Record(fields) => record_ok(fields),
    };
    ok.then_some(()).ok_or(TeamError::BadValue)
}

fn check_signal(
    kind: &str,
    value: &SignalValue,
    scope: SignalScope,
    latch: bool,
) -> Result<(), TeamError> {
    if !kind_ok(kind) {
        return Err(TeamError::BadKind);
    }
    check_value(value)?;
    if latch && scope == SignalScope::Member {
        return Err(TeamError::LatchOnMember);
    }
    Ok(())
}

impl Team {
    fn leader(&self) -> Option<usize> {
        let len = self.states.len();
        (0..len)
            .map(|step| (self.lead_anchor + step) % len)
            .find(|&index| self.states[index] == MemberState::Active)
    }

    /// Mark a member absent and clear what it owned. Latched team signals stay.
    fn drop_member(&mut self, index: usize) {
        self.states[index] = MemberState::Absent;
        self.member_signals.retain(|entry| entry.writer != index);
        self.team_signals
            .retain(|entry| entry.latched || entry.writer != index);
    }

    fn snapshot(&self, index: usize) -> TeamSnapshot {
        let view = |entry: &Entry, owner| SignalView {
            kind: entry.kind.clone(),
            owner,
            latched: entry.latched,
            value: entry.value.clone(),
        };
        let role = |index: usize| u8::try_from(index + 1).unwrap_or(u8::MAX);
        TeamSnapshot {
            role: role(index),
            leader: self.leader().map(role),
            members: self
                .names
                .iter()
                .zip(&self.states)
                .map(|(name, &state)| MemberView {
                    name: name.clone(),
                    state,
                })
                .collect(),
            signals: self
                .member_signals
                .iter()
                .map(|entry| view(entry, Some(role(entry.writer))))
                .chain(self.team_signals.iter().map(|entry| view(entry, None)))
                .collect(),
        }
    }
}

impl HubState {
    fn leave(&mut self, account: &str) {
        let Some(key) = self.home.remove(account) else {
            return;
        };
        self.generation = self.generation.wrapping_add(1);
        let Some(team) = self.teams.get_mut(&key) else {
            return;
        };
        if let Some(index) = team.names.iter().position(|name| name == account) {
            team.drop_member(index);
        }
        if team
            .states
            .iter()
            .all(|state| *state == MemberState::Absent)
        {
            self.teams.remove(&key);
        }
    }

    fn join(
        &mut self,
        account: &str,
        roster: &[String],
        state: MemberState,
    ) -> Result<(), TeamError> {
        if state == MemberState::Absent {
            self.leave(account);
            return Ok(());
        }
        let key = normalize_roster(roster)?;
        let index = key
            .iter()
            .position(|name| name == account)
            .ok_or(TeamError::NotInRoster)?;
        if self.home.get(account) != Some(&key) {
            self.leave(account);
        }
        let team = self.teams.entry(key.clone()).or_insert_with(|| Team {
            states: vec![MemberState::Absent; key.len()],
            names: key.clone(),
            lead_anchor: 0,
            member_signals: Vec::new(),
            team_signals: Vec::new(),
        });
        team.states[index] = state;
        self.home.insert(account.to_owned(), key);
        self.generation = self.generation.wrapping_add(1);
        Ok(())
    }

    fn member_mut(&mut self, account: &str) -> Result<(&mut Team, usize), TeamError> {
        let key = self.home.get(account).ok_or(TeamError::NotJoined)?;
        let team = self.teams.get_mut(key).ok_or(TeamError::NotJoined)?;
        let index = team
            .names
            .iter()
            .position(|name| name == account)
            .ok_or(TeamError::NotJoined)?;
        Ok((team, index))
    }

    /// The kind cap is per writer for member signals and per team otherwise.
    fn signal(
        &mut self,
        account: &str,
        kind: String,
        value: SignalValue,
        scope: SignalScope,
        latch: bool,
    ) -> Result<(), TeamError> {
        check_signal(&kind, &value, scope, latch)?;
        let (team, writer) = self.member_mut(account)?;
        let table = match scope {
            SignalScope::Member => &mut team.member_signals,
            SignalScope::Team => &mut team.team_signals,
        };
        let owns = |entry: &Entry| scope == SignalScope::Team || entry.writer == writer;
        let held = table
            .iter()
            .position(|entry| owns(entry) && entry.kind == kind);
        let count = table.iter().filter(|entry| owns(entry)).count();
        let nil = value == SignalValue::Nil;
        let entry = Entry {
            kind,
            value,
            writer,
            latched: latch,
        };
        match (held, nil) {
            (Some(i), true) => {
                table.remove(i);
            }
            (None, true) => {}
            (Some(i), false) => table[i] = entry,
            (None, false) if count >= MAX_KINDS => return Err(TeamError::TooManyKinds),
            (None, false) => table.push(entry),
        }
        Ok(())
    }
}

impl TeamHub {
    fn lock(&self) -> MutexGuard<'_, HubState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Apply one queued write for `account` (lowercase), whose present state
    /// the host supplies so a joiner enters as it is.
    pub fn apply(&self, account: &str, op: TeamOp, state: MemberState) -> Result<(), TeamError> {
        let mut hub = self.lock();
        match op {
            TeamOp::Join { roster } => hub.join(account, &roster, state),
            TeamOp::Leave => {
                hub.leave(account);
                Ok(())
            }
            TeamOp::Lead => {
                let (team, _) = hub.member_mut(account)?;
                let current = team.leader().unwrap_or(team.lead_anchor);
                team.lead_anchor = (current + 1) % team.names.len();
                Ok(())
            }
            TeamOp::Signal {
                kind,
                value,
                scope,
                latch,
            } => hub.signal(account, kind, value, scope, latch),
        }
    }

    /// Record a joined member's present state. A member that never joined is
    /// ignored; [`MemberState::Absent`] is [`Self::leave`].
    pub fn set_state(&self, account: &str, state: MemberState) {
        let mut hub = self.lock();
        if state == MemberState::Absent {
            hub.leave(account);
        } else if let Ok((team, index)) = hub.member_mut(account) {
            team.states[index] = state;
        }
    }

    /// Remove the account from its team: stop, error, retire, or slot drop.
    pub fn leave(&self, account: &str) {
        self.lock().leave(account);
    }

    /// Whether the account currently belongs to a team.
    pub fn tracks(&self, account: &str) -> bool {
        self.lock().home.contains_key(account)
    }

    /// The account's team as it reads now; `None` when it has not joined.
    pub fn snapshot(&self, account: &str) -> Option<TeamSnapshot> {
        let mut hub = self.lock();
        let (team, index) = hub.member_mut(account).ok()?;
        Some(team.snapshot(index))
    }

    /// Teams still held. Zero once every member of every team is absent.
    pub fn team_count(&self) -> usize {
        self.lock().teams.len()
    }

    /// Monotonic counter bumped whenever any account joins or leaves a team.
    pub fn generation(&self) -> u64 {
        self.lock().generation
    }

    /// Normalized roster names of `account`'s active team (`None` when `account` is not in a team).
    pub fn roster_members(&self, account: &str) -> Option<Vec<String>> {
        let norm = canonical_account_name(account);
        let hub = self.lock();
        let key = hub.home.get(&norm)?;
        let team = hub.teams.get(key)?;
        Some(team.names.clone())
    }
}

#[cfg(test)]
#[path = "team_tests.rs"]
mod tests;
