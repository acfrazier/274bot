//! Component properties: kind-specific decoded values and their accessor impl.

use super::contracts::ComponentType;
use serde::Deserialize;

/// Kind-specific properties borrowed from the verified selected catalog.
/// External code cannot construct, deserialize, or clone these properties;
/// only the catalog's private wire decoder builds them.
#[derive(Debug)]
pub struct ComponentProperties {
    pub(crate) inner: ComponentPropertyValues,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ComponentPropertyValues {
    /// Layer layout and child identities.
    Layer {
        /// Scroll extent.
        scroll: i32,
        /// Initial visibility flag.
        hidden: bool,
        /// Selected child component identities.
        child_ids: Vec<i32>,
    },
    /// Item grid flags and operation labels.
    Inventory {
        /// Whether items can be dragged.
        draggable: bool,
        /// Whether item operations are enabled.
        operable: bool,
        /// Whether items can be selected for use.
        usable: bool,
        /// Whether slots can be swapped.
        swappable: bool,
        /// Horizontal spacing between inventory slots.
        margin_x: i32,
        /// Vertical spacing between inventory slots.
        margin_y: i32,
        /// Selected operation labels, preserving absent slots.
        actions: Vec<Option<String>>,
        /// Decoded target mask.
        action_target: i32,
    },
    /// Rectangle drawing mode.
    Rect {
        /// Whether the rectangle is filled.
        fill: bool,
    },
    /// Text and selected font properties.
    Text {
        /// Centred text flag.
        centered: bool,
        /// Selected font identity.
        font_id: i32,
        /// Text shadow flag.
        shadowed: bool,
        /// Initial text.
        text: String,
        /// Active-state text.
        active_text: String,
    },
    /// Selected sprite names.
    Sprite {
        /// Inactive graphic.
        graphic: String,
        /// Active graphic.
        active_graphic: String,
    },
    /// Selected model and animation properties.
    Model {
        /// Inactive model identity.
        model: i32,
        /// Active model identity.
        active_model: i32,
        /// Inactive animation identity.
        anim: i32,
        /// Active animation identity.
        active_anim: i32,
        /// Model zoom.
        zoom: i32,
        /// X angle.
        xan: i32,
        /// Y angle.
        yan: i32,
    },
    /// Text inventory layout and operation labels.
    InventoryText {
        /// Centred text flag.
        centered: bool,
        /// Selected font identity.
        font_id: i32,
        /// Text shadow flag.
        shadowed: bool,
        /// Text colour.
        colour: i32,
        /// Horizontal spacing.
        margin_x: i32,
        /// Vertical spacing.
        margin_y: i32,
        /// Whether operations are enabled.
        operable: bool,
        /// Selected operation labels.
        actions: Vec<Option<String>>,
    },
    /// The unused component has no extra properties.
    Unused {},
}

impl ComponentProperties {
    /// Return the layer scroll extent, when present.
    pub fn scroll(&self) -> Option<i32> {
        match &self.inner {
            ComponentPropertyValues::Layer { scroll, .. } => Some(*scroll),
            _ => None,
        }
    }
    /// Return the layer visibility flag, when present.
    pub fn hidden(&self) -> Option<bool> {
        match &self.inner {
            ComponentPropertyValues::Layer { hidden, .. } => Some(*hidden),
            _ => None,
        }
    }
    /// Borrow the layer child identities, when present.
    pub fn child_ids(&self) -> Option<&[i32]> {
        match &self.inner {
            ComponentPropertyValues::Layer { child_ids, .. } => Some(child_ids),
            _ => None,
        }
    }
    /// Return whether inventory items can be dragged.
    pub fn draggable(&self) -> Option<bool> {
        match &self.inner {
            ComponentPropertyValues::Inventory { draggable, .. } => Some(*draggable),
            _ => None,
        }
    }
    /// Return whether inventory operations are enabled.
    pub fn operable(&self) -> Option<bool> {
        match &self.inner {
            ComponentPropertyValues::Inventory { operable, .. }
            | ComponentPropertyValues::InventoryText { operable, .. } => Some(*operable),
            _ => None,
        }
    }
    /// Return whether inventory items can be selected for use.
    pub fn usable(&self) -> Option<bool> {
        match &self.inner {
            ComponentPropertyValues::Inventory { usable, .. } => Some(*usable),
            _ => None,
        }
    }
    /// Return whether inventory slots can be swapped.
    pub fn swappable(&self) -> Option<bool> {
        match &self.inner {
            ComponentPropertyValues::Inventory { swappable, .. } => Some(*swappable),
            _ => None,
        }
    }
    /// Return the horizontal inventory spacing, when present.
    pub fn margin_x(&self) -> Option<i32> {
        match &self.inner {
            ComponentPropertyValues::Inventory { margin_x, .. }
            | ComponentPropertyValues::InventoryText { margin_x, .. } => Some(*margin_x),
            _ => None,
        }
    }
    /// Return the vertical inventory spacing, when present.
    pub fn margin_y(&self) -> Option<i32> {
        match &self.inner {
            ComponentPropertyValues::Inventory { margin_y, .. }
            | ComponentPropertyValues::InventoryText { margin_y, .. } => Some(*margin_y),
            _ => None,
        }
    }
    /// Borrow the inventory operation labels, preserving absent slots.
    pub fn actions(&self) -> Option<&[Option<String>]> {
        match &self.inner {
            ComponentPropertyValues::Inventory { actions, .. }
            | ComponentPropertyValues::InventoryText { actions, .. } => Some(actions),
            _ => None,
        }
    }
    /// Return the inventory target mask, when present.
    pub fn action_target(&self) -> Option<i32> {
        match &self.inner {
            ComponentPropertyValues::Inventory { action_target, .. } => Some(*action_target),
            _ => None,
        }
    }
    /// Return whether the rectangle is filled.
    pub fn fill(&self) -> Option<bool> {
        match &self.inner {
            ComponentPropertyValues::Rect { fill } => Some(*fill),
            _ => None,
        }
    }
    /// Return the text centring flag, when present.
    pub fn centered(&self) -> Option<bool> {
        match &self.inner {
            ComponentPropertyValues::Text { centered, .. }
            | ComponentPropertyValues::InventoryText { centered, .. } => Some(*centered),
            _ => None,
        }
    }
    /// Return the selected font identity, when present.
    pub fn font_id(&self) -> Option<i32> {
        match &self.inner {
            ComponentPropertyValues::Text { font_id, .. }
            | ComponentPropertyValues::InventoryText { font_id, .. } => Some(*font_id),
            _ => None,
        }
    }
    /// Return the text shadow flag, when present.
    pub fn shadowed(&self) -> Option<bool> {
        match &self.inner {
            ComponentPropertyValues::Text { shadowed, .. }
            | ComponentPropertyValues::InventoryText { shadowed, .. } => Some(*shadowed),
            _ => None,
        }
    }
    /// Borrow the initial text, when present.
    pub fn text(&self) -> Option<&str> {
        match &self.inner {
            ComponentPropertyValues::Text { text, .. } => Some(text),
            _ => None,
        }
    }
    /// Borrow the active-state text, when present.
    pub fn active_text(&self) -> Option<&str> {
        match &self.inner {
            ComponentPropertyValues::Text { active_text, .. } => Some(active_text),
            _ => None,
        }
    }
    /// Return the text inventory colour, when present.
    pub fn colour(&self) -> Option<i32> {
        match &self.inner {
            ComponentPropertyValues::InventoryText { colour, .. } => Some(*colour),
            _ => None,
        }
    }
    /// Borrow the inactive sprite name, when present.
    pub fn graphic(&self) -> Option<&str> {
        match &self.inner {
            ComponentPropertyValues::Sprite { graphic, .. } => Some(graphic),
            _ => None,
        }
    }
    /// Borrow the active sprite name, when present.
    pub fn active_graphic(&self) -> Option<&str> {
        match &self.inner {
            ComponentPropertyValues::Sprite { active_graphic, .. } => Some(active_graphic),
            _ => None,
        }
    }
    /// Return the inactive model identity, when present.
    pub fn model(&self) -> Option<i32> {
        match &self.inner {
            ComponentPropertyValues::Model { model, .. } => Some(*model),
            _ => None,
        }
    }
    /// Return the active model identity, when present.
    pub fn active_model(&self) -> Option<i32> {
        match &self.inner {
            ComponentPropertyValues::Model { active_model, .. } => Some(*active_model),
            _ => None,
        }
    }
    /// Return the inactive animation identity, when present.
    pub fn anim(&self) -> Option<i32> {
        match &self.inner {
            ComponentPropertyValues::Model { anim, .. } => Some(*anim),
            _ => None,
        }
    }
    /// Return the active animation identity, when present.
    pub fn active_anim(&self) -> Option<i32> {
        match &self.inner {
            ComponentPropertyValues::Model { active_anim, .. } => Some(*active_anim),
            _ => None,
        }
    }
    /// Return the model zoom, when present.
    pub fn zoom(&self) -> Option<i32> {
        match &self.inner {
            ComponentPropertyValues::Model { zoom, .. } => Some(*zoom),
            _ => None,
        }
    }
    /// Return the model X angle, when present.
    pub fn xan(&self) -> Option<i32> {
        match &self.inner {
            ComponentPropertyValues::Model { xan, .. } => Some(*xan),
            _ => None,
        }
    }
    /// Return the model Y angle, when present.
    pub fn yan(&self) -> Option<i32> {
        match &self.inner {
            ComponentPropertyValues::Model { yan, .. } => Some(*yan),
            _ => None,
        }
    }

    pub(crate) fn matches(&self, kind: ComponentType) -> bool {
        matches!(
            (&self.inner, kind),
            (ComponentPropertyValues::Layer { .. }, ComponentType::Layer)
                | (ComponentPropertyValues::Unused {}, ComponentType::Unused)
                | (
                    ComponentPropertyValues::Inventory { .. },
                    ComponentType::Inventory
                )
                | (ComponentPropertyValues::Rect { .. }, ComponentType::Rect)
                | (ComponentPropertyValues::Text { .. }, ComponentType::Text)
                | (
                    ComponentPropertyValues::Sprite { .. },
                    ComponentType::Sprite
                )
                | (ComponentPropertyValues::Model { .. }, ComponentType::Model)
                | (
                    ComponentPropertyValues::InventoryText { .. },
                    ComponentType::InventoryText
                )
        )
    }
}
