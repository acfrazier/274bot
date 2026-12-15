//! A compiled card's id, a picker choice and a loaded JS card — the card
//! identities the picker, Start and reload key on.

#[cfg(feature = "js")]
use super::schema::SchemaRef;
#[cfg(feature = "js")]
use super::states::CardRuntime;
use super::states::CardSource;
use script::ScriptSel;

/// A compiled card's id: the exact name the picker shows and Start keys on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CompiledCardId(&'static str);

impl CompiledCardId {
    pub(crate) fn from_script(id: script::CompiledId) -> Self {
        Self(id.0)
    }

    pub(crate) fn to_script(self) -> script::CompiledId {
        script::CompiledId(self.0)
    }

    /// The id text.
    pub fn as_str(self) -> &'static str {
        self.0
    }

    /// The built-in Quester card.
    pub const QUESTER: Self = Self(script::quester::card::CARD.id.0);

    /// The Questionable-style Quester v2 card.
    pub const QUESTER_V2: Self = Self(script::quester_v2::CARD.id.0);

    /// Whether this card is a Quester card (v1 or v2).
    pub const fn is_quester(self) -> bool {
        matches!(self.0.as_bytes(), b"Quester" | b"QuesterV2")
    }

    /// The compiled card with this exact id, if one is built in.
    pub fn lookup(name: &str) -> Option<Self> {
        script::compiled_id(name).map(Self::from_script)
    }
}

/// A picker choice: a compiled card, a loaded JS card or a Luau file.
#[derive(Debug, PartialEq, Eq)]
pub struct ScriptChoice(ScriptSel);

impl ScriptChoice {
    /// The same choice, copied (an explicit copy: the choice owns its
    /// lookup text).
    pub fn duplicate(&self) -> Self {
        Self(self.0.clone())
    }

    pub(crate) fn from_script(sel: ScriptSel) -> Self {
        Self(sel)
    }

    pub(crate) fn as_script(&self) -> &ScriptSel {
        &self.0
    }

    /// A compiled card.
    pub fn compiled(id: CompiledCardId) -> Self {
        Self(ScriptSel::Compiled(id.to_script()))
    }

    /// A loaded Luau file, identified by its path.
    pub fn luau(path: impl Into<String>) -> Self {
        Self(ScriptSel::Loaded(script::ScriptSource::File, path.into()))
    }

    /// A loaded JS card.
    pub fn loaded(source: CardSource, name: &str) -> Self {
        Self(ScriptSel::Loaded(source.to_script(), name.to_string()))
    }

    /// The compiled card, if this is one.
    pub fn compiled_id(&self) -> Option<CompiledCardId> {
        match &self.0 {
            ScriptSel::Compiled(id) => Some(CompiledCardId::from_script(*id)),
            ScriptSel::Loaded(..) => None,
        }
    }

    /// The loaded card's source and name, if this is one.
    pub fn loaded_card(&self) -> Option<(CardSource, &str)> {
        match &self.0 {
            ScriptSel::Loaded(source, name) => Some((CardSource::from_script(*source), name)),
            ScriptSel::Compiled(_) => None,
        }
    }

    /// The card's source (a compiled card is built in).
    pub fn source(&self) -> CardSource {
        match &self.0 {
            ScriptSel::Loaded(source, _) => CardSource::from_script(*source),
            ScriptSel::Compiled(_) => CardSource::Builtin,
        }
    }

    /// The label the picker shows and Start keys on.
    pub fn label(&self) -> &str {
        match &self.0 {
            ScriptSel::Compiled(id) => id.0,
            ScriptSel::Loaded(_, name) => name,
        }
    }
}

#[cfg(feature = "js")]
/// A loaded JS card.
#[derive(Debug, Clone, Copy)]
pub struct LoadedCard<'a>(&'a script_js::JsCard);

#[cfg(feature = "js")]
impl<'a> LoadedCard<'a> {
    pub(crate) fn new(card: &'a script_js::JsCard) -> Self {
        Self(card)
    }

    /// The registry name: a File card's file stem (or the name restored from
    /// the library store), a Catalog card's catalog name. It is the legacy
    /// settings lookup name, never the card identity and never what a picker
    /// shows; see [`Self::identity_id`] and [`Self::display_name`].
    pub fn name(&self) -> &'a str {
        &self.0.name
    }

    /// The legacy settings lookup name: the key old global overrides were
    /// saved under. Kept apart from [`Self::identity_key`], which names the
    /// per-profile bag.
    pub fn legacy_lookup_name(&self) -> &'a str {
        &self.0.name
    }

    /// The registry name. Presentation only.
    pub fn display_name(&self) -> &'a str {
        self.0.name.as_str()
    }

    /// The card's identity token, the one selection, assignment, Params,
    /// refresh and reload use: a File card's canonical path, a Catalog
    /// card's name.
    pub fn identity_id(&self) -> String {
        self.0.identity_id()
    }

    /// The host capabilities the card declares, by their display name.
    /// Declaring one is information for the operator, never a setting.
    pub fn declared_capabilities(&self) -> Vec<&'static str> {
        let declared = self.0.checked.capabilities();
        [script::manifest::HostCapability::HostPacketProtocol]
            .into_iter()
            .filter(|capability| declared.contains(*capability))
            .map(|capability| match capability {
                script::manifest::HostCapability::HostPacketProtocol => "host packet protocol",
            })
            .collect()
    }

    /// The origin file.
    pub fn path(&self) -> &'a std::path::Path {
        &self.0.path
    }

    /// Where the card came from.
    pub fn source(&self) -> CardSource {
        CardSource::from_script(self.0.source)
    }

    /// How it runs.
    pub fn runtime(&self) -> CardRuntime {
        CardRuntime::from_script(self.0.kind)
    }

    /// Its loader shape.
    pub fn shape(&self) -> super::states::LoadShape {
        super::states::LoadShape::from_script(self.0.shape())
    }

    /// Its settings schema.
    pub fn schema(&self) -> SchemaRef<'a> {
        SchemaRef::new(&self.0.settings_schema)
    }

    /// The origin text's SHA-256.
    pub fn sha256(&self) -> &'a str {
        &self.0.sha256
    }

    /// The description.
    pub fn description(&self) -> &'a str {
        &self.0.description
    }

    /// The category.
    pub fn category(&self) -> &'a str {
        &self.0.category
    }

    /// The tags.
    pub fn tags(&self) -> &'a [String] {
        &self.0.tags
    }

    /// Whether the card's JavaScript is compiled and ready to start.
    pub fn is_transpiled(&self) -> bool {
        !self.0.js.is_empty()
    }

    /// The persistence identity key.
    pub fn identity_key(&self) -> String {
        self.0.identity_key()
    }

    /// This card as a picker choice.
    pub fn choice(&self) -> ScriptChoice {
        ScriptChoice::from_script(ScriptSel::Loaded(self.0.source, self.0.identity_id()))
    }
}
