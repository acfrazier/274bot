//! One-Play, one-world BroadcastChannel broker for the frozen JiveKQ card.
//!
//! The browser API is only a shim endpoint. Membership, roster admission,
//! world and generation fencing, sequencing and lifecycle revocation live
//! here. A membership belongs to the script run, not to the connection: a
//! session boundary the isolate survives suspends it, and the relogged
//! session re-admits it only under the same run generation and world.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use parking_lot::Mutex;
use script::interact::InteractReq;

const PREFIX: &str = "rs2b0t:kq:v1:";
const MAX_GROUPS: usize = 16;
const LEFT: &str = "party member left or changed world";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum BrokerWorld {
    Local,
    Public(u16),
    Unavailable,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Delivery {
    pub account: String,
    pub generation: u64,
    pub event: InteractReq,
}

/// The Play-wide broker. Slot threads reach it through their own
/// [`SlotChannels`].
#[derive(Clone, Default)]
pub(crate) struct ChannelBroker(Arc<Mutex<Broker>>);

/// One slot thread's handle. Its keys are normalized once, and whether the
/// broker holds anything for the account is one atomic load, so a slot with
/// no channel never takes the Play-wide lock. The flag is the handle's own:
/// only this account's calls change what the broker holds for it, and each
/// of them re-reads that under the lock, so the broker keeps nothing per
/// profile once the account leaves.
#[derive(Clone)]
pub(crate) struct SlotChannels {
    broker: ChannelBroker,
    slot: String,
    account: String,
    tracked: Arc<AtomicBool>,
}

#[derive(Default)]
struct Broker {
    groups: HashMap<String, Group>,
    /// Accounts with a membership (live or suspended), or a live run the
    /// broker already told about a refused post. Nothing else is kept.
    accounts: HashMap<String, Account>,
}

struct Account {
    lifetime: Lifetime,
    /// Post refusals already reported under this lifetime: a surviving
    /// sender hears each once, not on every heartbeat.
    reported: HashSet<(u64, &'static str)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Lifetime {
    generation: u64,
    world: BrokerWorld,
    active: bool,
}

impl Lifetime {
    fn live(self) -> bool {
        self.active && self.world != BrokerWorld::Unavailable
    }
}

struct Group {
    roster: [String; 4],
    members: HashMap<String, Member>,
    seq: HashMap<String, u64>,
    diagnosed: HashSet<String>,
}

#[derive(Clone)]
struct Member {
    account: String,
    slot: String,
    generation: u64,
    world: BrokerWorld,
    channel_id: u64,
    active: bool,
}

impl ChannelBroker {
    /// The handle the slot thread of `slot` keeps for its whole life.
    pub(crate) fn slot(&self, slot: &str) -> SlotChannels {
        let account = normalize(slot);
        let held = self.0.lock().accounts.contains_key(&account);
        SlotChannels {
            broker: self.clone(),
            slot: slot.to_string(),
            account,
            tracked: Arc::new(AtomicBool::new(held)),
        }
    }
}

impl SlotChannels {
    /// The broker holds a membership (live or suspended) or refusal state
    /// for this account. Lock-free: every slot reads it every frame.
    pub(crate) fn tracks(&self) -> bool {
        self.tracked.load(Ordering::Acquire)
    }

    /// Publish this frame's script lifetime and world, then run the
    /// isolate's channel requests under it, in one lock. A change to a
    /// dead lifetime (Stop, no world) or a different run or world revokes
    /// the membership; the same run back in the same world resumes a
    /// suspended one.
    pub(crate) fn pump(
        &self,
        generation: u64,
        world: BrokerWorld,
        active: bool,
        reqs: Vec<InteractReq>,
    ) -> Vec<Delivery> {
        let now = Lifetime {
            generation,
            world,
            active,
        };
        let mut broker = self.broker.0.lock();
        let mut deliveries = broker.sync(&self.account, &self.slot, now);
        if active {
            for req in reqs {
                deliveries.extend(broker.handle(&self.account, &self.slot, now, req));
            }
        }
        self.settle(&mut broker);
        deliveries
    }

    /// A session boundary the isolate survives (a relog or a logout): the
    /// membership stays, and the group delivers nothing until this account
    /// resumes it under `generation` in its world.
    pub(crate) fn suspend(&self, generation: u64) -> Vec<Delivery> {
        let mut broker = self.broker.0.lock();
        let deliveries = broker.suspend(&self.account, generation);
        self.settle(&mut broker);
        deliveries
    }

    /// The run or the slot thread ended: leave every group now.
    pub(crate) fn leave(&self) -> Vec<Delivery> {
        let mut broker = self.broker.0.lock();
        let deliveries = broker.revoke(&self.account);
        broker.accounts.remove(&self.account);
        self.settle(&mut broker);
        deliveries
    }

    /// Mirror what the broker still holds for this account onto the flag,
    /// under the lock that changed it. Another account's leave can only
    /// drop this one's memberships, so the flag is never falsely clear:
    /// at worst this slot takes the lock once more and settles again.
    fn settle(&self, broker: &mut Broker) {
        self.tracked
            .store(broker.settle(&self.account), Ordering::Release);
    }
}

impl Broker {
    fn sync(&mut self, account: &str, slot: &str, now: Lifetime) -> Vec<Delivery> {
        let old = self.accounts.get(account).map(|state| state.lifetime);
        if old == Some(now) {
            return Vec::new();
        }
        let resumed = if now.live() {
            self.resume(account, slot, now)
        } else {
            None
        };
        let deliveries = resumed.unwrap_or_else(|| self.revoke(account));
        let state = self
            .accounts
            .entry(account.to_string())
            .or_insert_with(|| Account {
                lifetime: now,
                reported: HashSet::new(),
            });
        state.lifetime = now;
        state.reported.clear();
        deliveries
    }

    fn handle(
        &mut self,
        account: &str,
        slot: &str,
        lifetime: Lifetime,
        req: InteractReq,
    ) -> Vec<Delivery> {
        match req {
            InteractReq::ChannelOpen { channel_id, name } => {
                self.open(account, slot, lifetime, channel_id, &name)
            }
            InteractReq::ChannelPost {
                channel_id,
                name,
                data,
            } => self.post(account, slot, lifetime, channel_id, &name, data),
            InteractReq::ChannelClose { channel_id, name } => {
                self.close(account, lifetime.generation, channel_id, &name)
            }
            _ => Vec::new(),
        }
    }

    /// Keep an account only while it holds a membership, or while its live
    /// run holds reported refusals. True when the account is kept.
    fn settle(&mut self, account: &str) -> bool {
        let keep = self.accounts.get(account).is_some_and(|state| {
            self.is_member(account) || (state.lifetime.live() && !state.reported.is_empty())
        });
        if !keep {
            self.accounts.remove(account);
        }
        keep
    }

    fn is_member(&self, account: &str) -> bool {
        self.groups
            .values()
            .any(|group| group.members.contains_key(account))
    }

    fn open(
        &mut self,
        account: &str,
        slot: &str,
        lifetime: Lifetime,
        channel_id: u64,
        name: &str,
    ) -> Vec<Delivery> {
        let generation = lifetime.generation;
        if channel_id == 0 {
            return Vec::new();
        }
        let roster = match parse_channel(name) {
            Ok(roster) => roster,
            Err(message) => {
                return vec![status(slot, generation, channel_id, message)];
            }
        };
        if let Some(message) = self.open_refusal(account, lifetime.world, &roster, name) {
            return vec![status(slot, generation, channel_id, message)];
        }
        let group = self
            .groups
            .entry(name.to_string())
            .or_insert_with(|| Group {
                roster: roster.clone(),
                members: HashMap::new(),
                seq: HashMap::new(),
                diagnosed: HashSet::new(),
            });
        if group.roster != roster {
            return vec![status(
                slot,
                generation,
                channel_id,
                "JiveKQ roster identity mismatch",
            )];
        }
        group.members.insert(
            account.to_string(),
            Member {
                account: account.to_string(),
                slot: slot.to_string(),
                generation,
                world: lifetime.world,
                channel_id,
                active: true,
            },
        );
        group.diagnosed.remove(account);
        group.diagnostics()
    }

    /// The reason `account` may not open channel `name` now; `None` when it may.
    fn open_refusal(
        &self,
        account: &str,
        world: BrokerWorld,
        roster: &[String; 4],
        name: &str,
    ) -> Option<&'static str> {
        if !roster.iter().any(|member| member == account) {
            return Some("account is not in the JiveKQ roster");
        }
        if world == BrokerWorld::Unavailable {
            return Some("account has no active world");
        }
        if !self.groups.contains_key(name) && self.groups.len() >= MAX_GROUPS {
            return Some("BroadcastChannel group limit reached");
        }
        None
    }

    fn post(
        &mut self,
        account: &str,
        slot: &str,
        lifetime: Lifetime,
        channel_id: u64,
        name: &str,
        data: Vec<u8>,
    ) -> Vec<Delivery> {
        if let Some(message) = self.post_refusal(account, &lifetime, channel_id, name, &data) {
            let first = self
                .accounts
                .get_mut(account)
                .is_none_or(|state| state.reported.insert((channel_id, message)));
            return if first {
                vec![status(slot, lifetime.generation, channel_id, message)]
            } else {
                Vec::new()
            };
        }
        let Some(group) = self.groups.get_mut(name) else {
            return Vec::new();
        };
        if let Some(reason) = group.refusal() {
            if group.diagnosed.insert(account.to_string()) {
                return vec![status(slot, lifetime.generation, channel_id, reason)];
            }
            return Vec::new();
        }
        let seq = group.seq.entry(account.to_string()).or_default();
        *seq = seq.wrapping_add(1).max(1);
        let seq = *seq;
        deliveries_for(group, account, seq, &data)
    }

    /// The reason a message from `account` on channel `name` is refused; `None`
    /// when it may be sent.
    fn post_refusal(
        &self,
        account: &str,
        lifetime: &Lifetime,
        channel_id: u64,
        name: &str,
        data: &[u8],
    ) -> Option<&'static str> {
        if script::channel::decode(data).is_err() {
            return Some("BroadcastChannel message failed validation");
        }
        match self.groups.get(name) {
            None => Some("BroadcastChannel was not opened"),
            Some(group)
                if !group.members.get(account).is_some_and(|member| {
                    member.generation == lifetime.generation
                        && member.world == lifetime.world
                        && member.channel_id == channel_id
                }) =>
            {
                Some("BroadcastChannel sender lifetime is stale")
            }
            Some(_) => None,
        }
    }

    fn close(
        &mut self,
        account: &str,
        generation: u64,
        channel_id: u64,
        name: &str,
    ) -> Vec<Delivery> {
        let Some(group) = self.groups.get_mut(name) else {
            return Vec::new();
        };
        let owned = group.members.get(account).is_some_and(|member| {
            member.generation == generation && member.channel_id == channel_id
        });
        if !owned {
            return Vec::new();
        }
        group.members.remove(account);
        group.diagnosed.clear();
        let deliveries = group.diagnostics();
        if group.members.is_empty() {
            self.groups.remove(name);
        }
        deliveries
    }

    /// Hold the account's memberships across a session boundary. Its
    /// lifetime becomes dead, so the relogged session's first live pump
    /// either resumes them (same run, same world) or revokes them.
    fn suspend(&mut self, account: &str, generation: u64) -> Vec<Delivery> {
        let Some(state) = self.accounts.get_mut(account) else {
            return Vec::new();
        };
        state.lifetime = Lifetime {
            generation,
            world: BrokerWorld::Unavailable,
            active: false,
        };
        state.reported.clear();
        let mut deliveries = Vec::new();
        for group in self.groups.values_mut() {
            let Some(member) = group.members.get_mut(account) else {
                continue;
            };
            if member.active {
                member.active = false;
                group.diagnosed.clear();
                deliveries.extend(group.diagnostics());
            }
        }
        deliveries
    }

    /// Re-admit the account's suspended memberships under `now`. `None`
    /// when it holds none, or when any was suspended under another run
    /// generation or world: the caller revokes them all.
    fn resume(&mut self, account: &str, slot: &str, now: Lifetime) -> Option<Vec<Delivery>> {
        let mut suspended = self
            .groups
            .values()
            .filter_map(|group| group.members.get(account))
            .filter(|member| !member.active)
            .peekable();
        suspended.peek()?;
        if !suspended.all(|member| member.generation == now.generation && member.world == now.world)
        {
            return None;
        }
        let mut deliveries = Vec::new();
        for group in self.groups.values_mut() {
            let Some(member) = group.members.get_mut(account) else {
                continue;
            };
            if !member.active {
                member.slot = slot.to_string();
                member.active = true;
                group.diagnosed.clear();
                deliveries.extend(group.diagnostics());
            }
        }
        Some(deliveries)
    }

    fn revoke(&mut self, account: &str) -> Vec<Delivery> {
        let mut deliveries = Vec::new();
        self.groups.retain(|_, group| {
            if group.members.remove(account).is_some() {
                group.diagnosed.clear();
                for member in group.members.values() {
                    deliveries.push(status(
                        &member.slot,
                        member.generation,
                        member.channel_id,
                        LEFT,
                    ));
                    group.diagnosed.insert(member.account.clone());
                }
            }
            !group.members.is_empty()
        });
        deliveries
    }
}

impl Group {
    fn refusal(&self) -> Option<&'static str> {
        if self.members.len() != 4
            || self
                .roster
                .iter()
                .any(|account| !self.members.contains_key(account))
            || self.members.values().any(|member| !member.active)
        {
            return Some("waiting for all four JiveKQ roster members");
        }
        let mut worlds = self.members.values().map(|member| member.world);
        let first = worlds.next()?;
        if first == BrokerWorld::Unavailable || worlds.any(|world| world != first) {
            return Some("mixed-world JiveKQ roster refused");
        }
        None
    }

    fn diagnostics(&mut self) -> Vec<Delivery> {
        let Some(reason) = self.refusal() else {
            self.diagnosed.clear();
            return Vec::new();
        };
        self.members
            .values()
            .filter(|member| member.active)
            .filter(|member| self.diagnosed.insert(member.account.clone()))
            .map(|member| status(&member.slot, member.generation, member.channel_id, reason))
            .collect()
    }
}

fn status(account: &str, generation: u64, channel_id: u64, message: impl Into<String>) -> Delivery {
    Delivery {
        account: account.to_string(),
        generation,
        event: InteractReq::ChannelStatus {
            channel_id,
            message: message.into(),
        },
    }
}

/// One `ChannelMessage` for each other roster member that is in the group now.
fn deliveries_for(group: &Group, account: &str, seq: u64, data: &[u8]) -> Vec<Delivery> {
    group
        .roster
        .iter()
        .filter(|target| target.as_str() != account)
        .filter_map(|target| group.members.get(target))
        .map(|target| Delivery {
            account: target.slot.clone(),
            generation: target.generation,
            event: InteractReq::ChannelMessage {
                channel_id: target.channel_id,
                sender: account.to_string(),
                seq,
                data: data.to_vec(),
            },
        })
        .collect()
}

fn normalize(name: &str) -> String {
    name.trim()
        .to_lowercase()
        .split(|character: char| character == '_' || character.is_whitespace())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_channel(name: &str) -> Result<[String; 4], &'static str> {
    let roster = name
        .strip_prefix(PREFIX)
        .ok_or("only rs2b0t:kq:v1 channels are supported")?
        .split(',')
        .map(normalize)
        .collect::<Vec<_>>();
    if roster.len() != 4
        || roster.iter().any(|name| name.is_empty() || name.len() > 12)
        || roster.iter().collect::<HashSet<_>>().len() != 4
    {
        return Err("JiveKQ channel requires four distinct account names");
    }
    roster
        .try_into()
        .map_err(|_| "JiveKQ channel requires four account names")
}
