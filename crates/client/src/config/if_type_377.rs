//! Revision-377 interface component decoder and sparse interface archive.
//!
//! Java source anchors below are relative to `src/main/java/jagex2/` in the
//! read-only Client-Java 377 checkout. Component defaults and fields use
//! `config/Component.java:14-230`; decoding uses `config/Component.java:313-554`.
//! `unpack`, lazy `get` and `unloadCom` use `config/Component.java:557-587`,
//! `config/Component.java:256-266`, and `config/Component.java:589-600`.
//! Type 8 text is 377-only at `config/Component.java:524-526`; the 289
//! component branches at `config/IfType.java:269-400` stop at type 7.
//! Script semantics use revision-377 `client/Client.java:11174-11302`.
//! Client-Java 289's `client/Client.java:10274-10403` also observes IDs 0-20.
//! This module never maps unknown 377 words through a 289 opcode table.

mod archive;
mod decode;
mod script;

pub use archive::{
    ClientCodeLayers377, InterfaceArchive377, InterfaceScanStats377, SavedRecord377,
};
pub use script::{parse_script_377, ScriptInstruction377, ScriptOpcode377, ScriptParseError377};

/// A sprite reference from Java's `getImage(index, name)` call.
///
/// The source string is split at its final comma, as `Component.decode` does.
/// Media pixels are not loaded here.
#[derive(Debug, PartialEq, Eq)]
pub struct SpriteRef377 {
    pub name: String,
    pub index: i32,
}

/// One revision-377 interface component, before any runtime rendering or
/// interaction state is applied.
///
/// Field names follow the Java source where practical. Java-null references
/// remain `None`; a decoded empty string remains `Some(String::new())` unless
/// Java explicitly converts it to null (for example, empty `iop` entries).
#[derive(Debug, Default, PartialEq)]
pub struct IfType377 {
    pub id: i32,
    pub layer: i32,
    pub r#type: i32,
    pub button_type: i32,
    pub client_code: i32,
    pub width: i32,
    pub height: i32,
    /// Java `byte trans`, sign-extended from the input byte.
    pub trans: i32,
    /// Java `overlayer`, after its zero-to-minus-one sentinel conversion.
    pub overlayer: i32,
    /// Java's six unencoded runtime integers remain zero on a fresh decode.
    pub field_700: i32,
    pub field_709: i32,
    pub field_710: i32,
    pub field_713: i32,
    pub field_717: i32,
    pub field_741: i32,
    pub script_comparator: Option<Vec<i32>>,
    pub script_operand: Option<Vec<i32>>,
    /// Every unsigned-short word is retained in its original order.
    pub scripts: Option<Vec<Vec<i32>>>,
    pub scroll: i32,
    pub hide: bool,
    pub children: Option<Vec<i32>>,
    pub child_x: Option<Vec<i32>>,
    pub child_y: Option<Vec<i32>>,
    /// Java `field707` and `field715`, decoded only for type 1.
    pub field_707: i32,
    pub field_715: bool,
    pub inv_slot_obj_id: Option<Vec<i32>>,
    pub inv_slot_obj_count: Option<Vec<i32>>,
    pub draggable: bool,
    pub interactable: bool,
    pub usable: bool,
    pub swappable: bool,
    pub margin_x: i32,
    pub margin_y: i32,
    pub inv_slot_offset_x: Option<Vec<i32>>,
    pub inv_slot_offset_y: Option<Vec<i32>>,
    /// The 20 Java `invSlotGraphic` entries, represented as media references.
    pub inv_slot_graphic: Option<Vec<Option<SpriteRef377>>>,
    /// Java `iop`, allocated only by component types 2 and 7.
    pub iop: Option<[Option<String>; 5]>,
    pub fill: bool,
    pub center: bool,
    /// Java's font-array index. The renderer resolves it against its font set.
    pub font_index: i32,
    pub shadowed: bool,
    pub text: Option<String>,
    pub active_text: Option<String>,
    pub colour: i32,
    pub active_colour: i32,
    pub over_colour: i32,
    pub active_over_colour: i32,
    pub graphic: Option<SpriteRef377>,
    pub active_graphic: Option<SpriteRef377>,
    pub model_type: i32,
    pub model: i32,
    pub active_model_type: i32,
    pub active_model: i32,
    pub anim: i32,
    pub active_anim: i32,
    pub zoom: i32,
    pub xan: i32,
    pub yan: i32,
    pub target_verb: Option<String>,
    pub target_text: Option<String>,
    pub target_mask: i32,
    /// Java `option`, including its button-specific defaults.
    pub option: Option<String>,
}
