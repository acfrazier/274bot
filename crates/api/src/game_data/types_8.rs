use super::*;

/// Why one step publishes no spawn. A coverage record is a sibling, not a row.
#[derive(Debug, Deserialize, Clone)]
pub struct TalkKeyCoverageRecord {
    pub class: String,
    pub family: String,
    pub alias: String,
    pub reason: String,
}

/// Selected talk steps and key keepers. Absence is `None`, not an empty list.
/// `talk`, `keys`, and `coverage` have no serde default: a present family that
/// omits one is a decode error, and so is an empty list. A step whose spawn is
/// not unique keeps its row and records coverage instead of dropping the row.
#[derive(Debug, Deserialize, Clone)]
pub struct TalkKeyFacts {
    pub talk: Vec<TalkKeyTalkRow>,
    pub keys: Vec<TalkKeyKeyRow>,
    pub coverage: Vec<TalkKeyCoverageRecord>,
}

/// One jm2 `==== NPC ====` spawn in world coordinates for a published giver.
/// `plane` is the scene plane, never the `level` field of a coordinate triple.
#[derive(Debug, Deserialize, Clone)]
pub struct TrioGiverSpawn {
    pub x: i32,
    pub z: i32,
    pub plane: i32,
}

/// One selected coordinate-tool giver: the packed NPC identity itself, plus the
/// world tile it stands on. `spawn` is omitted when the jm2 spawn is not unique;
/// a present-but-null spawn is a decode error, not an absent one. The row is the
/// identity, never a clue alias wrapping a nested npc.
#[derive(Debug, Deserialize, Clone)]
pub struct TrioGiverRow {
    pub alias: String,
    pub id: i32,
    pub name: String,
    #[serde(default, deserialize_with = "deserialize_present_trio_giver_spawn")]
    pub spawn: Option<TrioGiverSpawn>,
}

/// Why one giver publishes no spawn. A coverage record is a sibling, not a row.
#[derive(Debug, Deserialize, Clone)]
pub struct TrioGiverCoverageRecord {
    pub class: String,
    pub family: String,
    pub alias: String,
    pub reason: String,
}

/// Selected givers and their unknown-spawn coverage. Absence is `None`, not an
/// empty list. Neither `rows` nor `coverage` has a serde default: a present
/// family that omits either is a decode error. Empty `coverage` is allowed only
/// when every row published a unique spawn, and then it is required.
#[derive(Debug, Deserialize, Clone)]
pub struct TrioGiverFacts {
    pub rows: Vec<TrioGiverRow>,
    pub coverage: Vec<TrioGiverCoverageRecord>,
}

/// One content-defined delta-sign branch of a held-item seek.
#[derive(Debug, Deserialize, Clone)]
pub struct SeekDirection {
    /// The exact message emitted for this delta sign.
    pub message: String,
    /// The signed direction on the world x axis (`-1`, `0`, or `1`).
    pub dx: i32,
    /// The signed direction on the world z axis (`-1`, `0`, or `1`).
    pub dz: i32,
}

/// Content-derived direction-seeking facts for one held item.
#[derive(Debug, Deserialize, Clone)]
pub struct DirectionSeekFacts {
    /// The held-item object config alias whose handler locates the target.
    pub held: String,
    /// The selected content's operation label for the held item.
    pub op: String,
    /// The NPC config alias spawned when the player is within reveal distance.
    pub npc: String,
    /// The eight exact messages and their delta-sign vectors.
    pub directions: Vec<SeekDirection>,
    /// The exact message emitted when the target is found nearby.
    pub found_message: String,
    /// World-space `[x, z, plane]` centres selected by the random spawn cases.
    pub spawn_centres: Vec<[i32; 3]>,
    /// Maximum radius passed to the spawn procedure's `map_findsquare`.
    pub placement_radius: u16,
    /// Strict NPC appearance threshold from `distance(coord, npc_coord) < N`.
    pub reveal_distance: u16,
    /// Target lifetime passed to the near-branch `npc_add`, in game ticks.
    pub lifetime_ticks: u32,
}

/// A row either publishes a spawn or omits the key. `null` is neither, so it is
/// refused instead of silently decoding as an absent spawn.
pub(super) fn deserialize_present_spawn<'de, D>(
    deserializer: D,
) -> Result<Option<TalkKeySpawn>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    present_spawn(deserializer, "talk_key")
}

/// The same rule for the sibling giver family, under its own name.
fn deserialize_present_trio_giver_spawn<'de, D>(
    deserializer: D,
) -> Result<Option<TrioGiverSpawn>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    present_spawn(deserializer, "trio_givers")
}

fn present_spawn<'de, D, T>(deserializer: D, family: &str) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    if value.is_null() {
        return Err(serde::de::Error::custom(format!(
            "{family} spawn must be omitted, not null"
        )));
    }
    T::deserialize(value)
        .map(Some)
        .map_err(serde::de::Error::custom)
}

/// A content state that refuses a gather method while it holds. Wire names
/// are the extractor's `forbidden_states` strings.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum GatherForbiddenState {
    /// The memberfish guard `~mm_wearing_greegree = true`: refused while the
    /// player wears a greegree (`mm_greegree` category).
    MonkeyForm,
}

/// One generated `gather_resources` row. `key` is the selectable setting value;
/// `aliases` keeps pre-group fishing ids resolvable; `selectable == false` rows carry a `gap` code.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GatherResourceOption {
    pub skill: String,
    /// First method id, retained as the representative method for consumers
    /// that need one (e.g. resource-level rows).
    pub method: String,
    pub methods: Vec<String>,
    pub aliases: Vec<String>,
    pub key: String,
    pub resources: Vec<String>,
    pub label: String,
    #[serde(default)]
    pub level: u16,
    pub selectable: bool,
    #[serde(default)]
    pub gap: Option<String>,
    /// Content states that refuse this row's methods while they hold.
    #[serde(default)]
    pub forbidden_states: Vec<GatherForbiddenState>,
}

/// A build-time named gathering camp. Its box selects a resource anchor;
/// runtime gathering still uses the operator's radius around that anchor.
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct GatherSiteOption {
    pub id: String,
    pub skill: String,
    pub label: String,
    pub region: crate::gather_methods::SceneRegionInput,
    pub keys: Vec<GatherSiteKey>,
    /// Walk requirements the Gatherer already enforces through nav. The label
    /// names them; no gate reads this list. Empty when nothing gates the site.
    #[serde(default)]
    pub requires: Vec<GatherSiteRequirement>,
    /// User-facing reason that Bank mode cannot use this site. Other dispositions remain available.
    #[serde(default)]
    pub banking_unavailable: Option<String>,
}

/// One requirement a published gather site names. `kind` selects the variant.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GatherSiteRequirement {
    /// A skill at or above `level` (`stat(skill) >= level`).
    Skill { skill: String, level: u16 },
    /// A quest that must be complete.
    Quest { name: String },
    /// An item that must be worn (`inv_total(worn, item) > 0`), named for the label.
    Worn { item: i32, name: String },
}

#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GatherSiteKey {
    pub key: String,
    pub count: usize,
}

/// Source-proven identities for generic, quest-completion, and chapter scrolls and book continuation.
/// Chat message/objbox pages continue through the snapshot's chat controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DialogueUiIds {
    pub scroll_root: i32,
    pub quest_scroll_root: i32,
    /// Chapter-page main root. `None` only when the revision's interface pack
    /// has no `inter_199` row: that revision publishes no chapter pages at all,
    /// so no id here means "chapter page" (never a guessed one).
    pub chapter_root: Option<i32>,
    pub book_root: i32,
    pub book_forward: i32,
    pub book_close: i32,
    pub book_forward_marker: i32,
}

/// Generated chapter identity: an interface id, or the explicit `null` that
/// says this revision publishes no chapter page. The generated key itself is
/// required; an absent key is a decode error, never a silent `None`.
enum ChapterRootWire {
    Id(i32),
    Absent,
}

impl<'de> Deserialize<'de> for ChapterRootWire {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::Visitor;

        struct WireVisitor;

        impl<'de> Visitor<'de> for WireVisitor {
            type Value = ChapterRootWire;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a dialogue interface id or null")
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(ChapterRootWire::Absent)
            }

            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(ChapterRootWire::Absent)
            }

            fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                deserializer.deserialize_any(WireVisitor)
            }

            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
                i32::try_from(value)
                    .map(ChapterRootWire::Id)
                    .map_err(|_| E::custom("dialogue interface id is out of range"))
            }

            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                i32::try_from(value)
                    .map(ChapterRootWire::Id)
                    .map_err(|_| E::custom("dialogue interface id is out of range"))
            }
        }

        deserializer.deserialize_any(WireVisitor)
    }
}

impl<'de> Deserialize<'de> for DialogueUiIds {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            scroll_root: i32,
            quest_scroll_root: i32,
            chapter_root: ChapterRootWire,
            book_root: i32,
            book_forward: i32,
            book_close: i32,
            book_forward_marker: i32,
        }

        let wire = Wire::deserialize(deserializer)?;
        Ok(DialogueUiIds {
            scroll_root: wire.scroll_root,
            quest_scroll_root: wire.quest_scroll_root,
            chapter_root: match wire.chapter_root {
                ChapterRootWire::Id(id) => Some(id),
                ChapterRootWire::Absent => None,
            },
            book_root: wire.book_root,
            book_forward: wire.book_forward,
            book_close: wire.book_close,
            book_forward_marker: wire.book_forward_marker,
        })
    }
}

impl DialogueUiIds {
    pub(super) fn available(&self) -> bool {
        let required = [
            self.scroll_root,
            self.quest_scroll_root,
            self.book_root,
            self.book_forward,
            self.book_close,
            self.book_forward_marker,
        ];
        required
            .iter()
            .enumerate()
            .all(|(index, id)| *id > 0 && !required[..index].contains(id))
            && self
                .chapter_root
                .is_none_or(|chapter| chapter > 0 && !required.contains(&chapter))
    }
}
