use std::any::Any;
use std::sync::Arc;

#[cfg(feature = "scenario-luau")]
use crate::manifest::ScenarioBody;
#[cfg(feature = "scenario-luau")]
use crate::scenario::LuauScenarioExtension;
use script::surface::{SurfaceCard, SurfaceFamily, SurfaceKind};

/// Frozen source and card identity for one admitted Luau start.
#[derive(Debug)]
pub struct LuauStartCard {
    pub card_name: Arc<str>,
    pub source: Arc<str>,
    #[cfg(feature = "scenario-luau")]
    pub(super) scenario_body: Option<ScenarioBody>,
    #[cfg(feature = "scenario-luau")]
    pub(super) scenario_extension: Option<LuauScenarioExtension>,
}

impl LuauStartCard {
    pub fn new(card_name: impl Into<Arc<str>>, source: impl Into<Arc<str>>) -> Self {
        Self {
            card_name: card_name.into(),
            source: source.into(),
            #[cfg(feature = "scenario-luau")]
            scenario_body: None,
            #[cfg(feature = "scenario-luau")]
            scenario_extension: None,
        }
    }

    #[cfg(feature = "scenario-luau")]
    pub fn new_scenario(
        card_name: impl Into<Arc<str>>,
        source: ScenarioBody,
        extension: LuauScenarioExtension,
    ) -> Self {
        Self {
            card_name: card_name.into(),
            source: Arc::clone(source.as_arc()),
            scenario_body: Some(source),
            scenario_extension: Some(extension),
        }
    }
}

impl SurfaceCard for LuauStartCard {
    fn kind(&self) -> SurfaceKind {
        SurfaceKind::Luau
    }

    fn family(&self) -> Option<SurfaceFamily> {
        Some(SurfaceFamily::LuauV2)
    }
    fn extension_dock(&self) -> Option<&script::surface::extension::ExtensionDock> {
        #[cfg(feature = "scenario-luau")]
        {
            self.scenario_extension
                .as_ref()
                .map(|extension| extension.dock().as_ref())
        }
        #[cfg(not(feature = "scenario-luau"))]
        {
            None
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
