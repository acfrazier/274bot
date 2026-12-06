//! Per-isolate V8 keys and cached immutable result templates for bank rows.
use crate::runtime::v8_runtime::Runtime;
use std::{cell::RefCell, rc::Rc};

pub(super) const BANK_ACCESS_SHAPES: usize = 5;
pub(super) const BANK_REQUIREMENT_SHAPES: usize = 8;
const BANK_RESULT_SHAPE_COUNT: usize = 2 * BANK_ACCESS_SHAPES * BANK_REQUIREMENT_SHAPES;

/// Per-isolate V8 keys and immutable result templates. This cache holds no
/// materialized bank rows. Session reset can keep these bounded shapes, and
/// stopping the isolate drops every Global on its owning thread.
pub(super) struct BankResultShapes {
    keys: BankResultKeys,
    shapes: [Option<BankResultShape>; BANK_RESULT_SHAPE_COUNT],
}

pub(super) struct BankResultKeys {
    name: v8::Global<v8::String>,
    tile: v8::Global<v8::String>,
    approach: v8::Global<v8::String>,
    npc_access: v8::Global<v8::String>,
    access: v8::Global<v8::String>,
    op: v8::Global<v8::String>,
    open_first: v8::Global<v8::String>,
    choose: v8::Global<v8::String>,
    requires: v8::Global<v8::String>,
    skill: v8::Global<v8::String>,
    quest: v8::Global<v8::String>,
    setting: v8::Global<v8::String>,
    level: v8::Global<v8::String>,
}

struct BankResultShape {
    row: v8::Global<v8::ObjectTemplate>,
    access: Option<v8::Global<v8::ObjectTemplate>>,
    open_first: Option<v8::Global<v8::ObjectTemplate>>,
    requires: Option<v8::Global<v8::ObjectTemplate>>,
    skill: Option<v8::Global<v8::ObjectTemplate>>,
}

pub(super) struct BankResultKeyLocals<'s> {
    pub(super) name: v8::Local<'s, v8::String>,
    pub(super) tile: v8::Local<'s, v8::String>,
    pub(super) approach: v8::Local<'s, v8::String>,
    pub(super) npc_access: v8::Local<'s, v8::String>,
    pub(super) access: v8::Local<'s, v8::String>,
    pub(super) op: v8::Local<'s, v8::String>,
    pub(super) open_first: v8::Local<'s, v8::String>,
    pub(super) choose: v8::Local<'s, v8::String>,
    pub(super) requires: v8::Local<'s, v8::String>,
    pub(super) skill: v8::Local<'s, v8::String>,
    pub(super) quest: v8::Local<'s, v8::String>,
    pub(super) setting: v8::Local<'s, v8::String>,
    pub(super) level: v8::Local<'s, v8::String>,
}

pub(super) struct BankResultShapeLocals<'s> {
    pub(super) row: v8::Local<'s, v8::ObjectTemplate>,
    pub(super) access: Option<v8::Local<'s, v8::ObjectTemplate>>,
    pub(super) open_first: Option<v8::Local<'s, v8::ObjectTemplate>>,
    pub(super) requires: Option<v8::Local<'s, v8::ObjectTemplate>>,
    pub(super) skill: Option<v8::Local<'s, v8::ObjectTemplate>>,
}

impl BankResultKeys {
    fn create(scope: &mut v8::PinScope) -> Result<Self, String> {
        fn key(
            scope: &mut v8::PinScope,
            name: &'static str,
        ) -> Result<v8::Global<v8::String>, String> {
            let value =
                v8::String::new_from_utf8(scope, name.as_bytes(), v8::NewStringType::Internalized)
                    .ok_or_else(|| {
                        format!("bank result key {name}: v8 string allocation failed")
                    })?;
            Ok(v8::Global::new(scope, value))
        }

        Ok(Self {
            name: key(scope, "name")?,
            tile: key(scope, "tile")?,
            approach: key(scope, "approach")?,
            npc_access: key(scope, "npcAccess")?,
            access: key(scope, "access")?,
            op: key(scope, "op")?,
            open_first: key(scope, "openFirst")?,
            choose: key(scope, "choose")?,
            requires: key(scope, "requires")?,
            skill: key(scope, "skill")?,
            quest: key(scope, "quest")?,
            setting: key(scope, "setting")?,
            level: key(scope, "level")?,
        })
    }

    /// Every schema field name with its interned key, in the wire spelling.
    fn entries(&self) -> [(&'static str, &v8::Global<v8::String>); 13] {
        [
            ("name", &self.name),
            ("tile", &self.tile),
            ("approach", &self.approach),
            ("npcAccess", &self.npc_access),
            ("access", &self.access),
            ("op", &self.op),
            ("openFirst", &self.open_first),
            ("choose", &self.choose),
            ("requires", &self.requires),
            ("skill", &self.skill),
            ("quest", &self.quest),
            ("setting", &self.setting),
            ("level", &self.level),
        ]
    }

    fn local<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        field: &str,
    ) -> Option<v8::Local<'s, v8::String>> {
        let (_, key) = self
            .entries()
            .into_iter()
            .find(|(name, _)| *name == field)?;
        Some(v8::Local::new(scope, key))
    }

    fn locals<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> BankResultKeyLocals<'s> {
        BankResultKeyLocals {
            name: v8::Local::new(scope, &self.name),
            tile: v8::Local::new(scope, &self.tile),
            approach: v8::Local::new(scope, &self.approach),
            npc_access: v8::Local::new(scope, &self.npc_access),
            access: v8::Local::new(scope, &self.access),
            op: v8::Local::new(scope, &self.op),
            open_first: v8::Local::new(scope, &self.open_first),
            choose: v8::Local::new(scope, &self.choose),
            requires: v8::Local::new(scope, &self.requires),
            skill: v8::Local::new(scope, &self.skill),
            quest: v8::Local::new(scope, &self.quest),
            setting: v8::Local::new(scope, &self.setting),
            level: v8::Local::new(scope, &self.level),
        }
    }
}

impl BankResultShape {
    fn create(
        scope: &mut v8::PinScope,
        keys: &BankResultKeys,
        value: &serde_json::Value,
    ) -> Result<Self, String> {
        let row = bank_result_template(scope, value, keys)?;
        let access_value = value.get("npcAccess").or_else(|| value.get("access"));
        let access = access_value
            .map(|value| bank_result_template(scope, value, keys))
            .transpose()?;
        let open_first = value
            .get("access")
            .and_then(|value| value.get("openFirst"))
            .map(|value| bank_result_template(scope, value, keys))
            .transpose()?;
        let requires = value
            .get("requires")
            .map(|value| bank_result_template(scope, value, keys))
            .transpose()?;
        let skill = value
            .get("requires")
            .and_then(|value| value.get("skill"))
            .map(|value| bank_result_template(scope, value, keys))
            .transpose()?;
        Ok(Self {
            row,
            access,
            open_first,
            requires,
            skill,
        })
    }

    fn locals<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> BankResultShapeLocals<'s> {
        BankResultShapeLocals {
            row: v8::Local::new(scope, &self.row),
            access: self
                .access
                .as_ref()
                .map(|template| v8::Local::new(scope, template)),
            open_first: self
                .open_first
                .as_ref()
                .map(|template| v8::Local::new(scope, template)),
            requires: self
                .requires
                .as_ref()
                .map(|template| v8::Local::new(scope, template)),
            skill: self
                .skill
                .as_ref()
                .map(|template| v8::Local::new(scope, template)),
        }
    }
}

impl BankResultShapes {
    fn create(scope: &mut v8::PinScope) -> Result<Self, String> {
        Ok(Self {
            keys: BankResultKeys::create(scope)?,
            shapes: std::array::from_fn(|_| None),
        })
    }

    pub(super) fn shape<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        value: &serde_json::Value,
        index: usize,
    ) -> Result<(BankResultShapeLocals<'s>, BankResultKeyLocals<'s>), String> {
        let Some(slot) = self.shapes.get_mut(index) else {
            return Err("bank result shape key exceeds its schema bound".into());
        };
        if slot.is_none() {
            *slot = Some(BankResultShape::create(scope, &self.keys, value)?);
        }
        let shape = slot
            .as_ref()
            .ok_or_else(|| "bank result shape was not cached".to_string())?;
        Ok((shape.locals(scope), self.keys.locals(scope)))
    }
}

fn bank_result_template(
    scope: &mut v8::PinScope,
    value: &serde_json::Value,
    keys: &BankResultKeys,
) -> Result<v8::Global<v8::ObjectTemplate>, String> {
    let fields = value
        .as_object()
        .ok_or_else(|| "bank result shape is not an object".to_string())?;
    let template = v8::ObjectTemplate::new(scope);
    let placeholder: v8::Local<v8::Data> = v8::undefined(scope).into();
    for field in fields.keys() {
        let key = keys
            .local(scope, field)
            .ok_or_else(|| format!("bank result schema has no field `{field}`"))?;
        template.set(key.into(), placeholder);
    }
    Ok(v8::Global::new(scope, template))
}

pub(super) fn install_bank_result_shapes(runtime: &mut Runtime) -> Result<(), String> {
    let shapes = {
        crate::runtime::v8_runtime::scope!(scope, runtime);
        Rc::new(RefCell::new(BankResultShapes::create(scope)?))
    };
    if runtime.isolate().set_slot(shapes) {
        Ok(())
    } else {
        Err("bank result shape cache already installed".into())
    }
}
