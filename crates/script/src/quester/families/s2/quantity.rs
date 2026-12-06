//! Quantity documents and the `quantity` plans of gather/observe/thieve.

use super::*;
use api::quest_progress::{EvidenceStamp, QuestProgress};

#[derive(Debug)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "path-schema", serde(untagged))]
pub(crate) enum QuantityDocument {
    /// Fixed item quantity; values below 1 are rejected by the compiler.
    Fixed(#[cfg_attr(feature = "path-schema", schemars(range(min = 1)))] i32),
    /// Count of a declared journal flag, optionally reduced by held items.
    Progress(ProgressQuantityDocument),
}

impl<'de> serde::Deserialize<'de> for QuantityDocument {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct QuantityVisitor;

        impl<'de> serde::de::Visitor<'de> for QuantityVisitor {
            type Value = QuantityDocument;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("an integer quantity or a progress quantity object")
            }

            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
                i32::try_from(value)
                    .map(QuantityDocument::Fixed)
                    .map_err(E::custom)
            }

            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                i32::try_from(value)
                    .map(QuantityDocument::Fixed)
                    .map_err(E::custom)
            }

            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                map: M,
            ) -> Result<Self::Value, M::Error> {
                ProgressQuantityDocument::deserialize(serde::de::value::MapAccessDeserializer::new(
                    map,
                ))
                .map(QuantityDocument::Progress)
            }
        }

        deserializer.deserialize_any(QuantityVisitor)
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct ProgressQuantityDocument {
    /// Journal flag which supplies the current item count.
    pub(super) progress: ProgressCountDocument,
    /// Optional held item subtracted from the journal count.
    #[serde(default)]
    pub(super) minus_item: Option<String>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct ProgressCountDocument {
    /// Symbolic quest key whose journal is read.
    pub(super) quest: String,
    /// Declared counted flag in that journal.
    pub(super) flag: String,
}

#[derive(Debug, Clone)]
pub(crate) enum QuantityPlan {
    Fixed(i32),
    Progress {
        quest: FactKey,
        flag: FactKey,
        minus_item: Option<i32>,
    },
}

impl QuantityPlan {
    pub(super) fn fixed(&self) -> Option<i32> {
        match self {
            Self::Fixed(qty) => Some(*qty),
            Self::Progress { .. } => None,
        }
    }

    pub(in crate::quester::families) fn evaluate(
        &self,
        cx: &PredicateContext<'_, '_>,
    ) -> Option<i32> {
        self.evaluate_parts(cx.cx, cx.progress, cx.required_after)
    }

    pub(crate) fn evaluate_step(&self, cx: &StepContext<'_, '_>) -> Option<i32> {
        self.evaluate_parts(&cx.tick.cx, cx.progress, cx.required_after)
    }

    fn evaluate_parts(
        &self,
        cx: &ActionContext<'_>,
        progress: &[QuestProgress],
        required_after: EvidenceStamp,
    ) -> Option<i32> {
        let Self::Progress {
            quest,
            flag: flag_key,
            minus_item,
        } = self
        else {
            return self.fixed();
        };

        let progress = progress.iter().find(|progress| {
            progress.quest == *quest && progress.evidence.run == required_after.run
        })?;
        if !matches!(&progress.stage, Knowledge::Known(_)) {
            return None;
        }
        let flag = progress.flags.iter().find(|flag| flag.flag == *flag_key)?;
        if flag.truth != Truth::True {
            return None;
        }
        let mut qty = i64::from(flag.count?);
        if let Some(id) = minus_item {
            let snapshot = cx.snapshot();
            let inventory = snapshot.inventory()?;
            let held = inventory
                .value
                .iter()
                .filter(|item| item.def.id == *id)
                .map(|item| i64::from(item.count.max(0)))
                .sum::<i64>();
            qty = qty.saturating_sub(held).max(0);
        }
        Some(qty.min(i64::from(i32::MAX)) as i32)
    }
}

pub(crate) fn compile_quantity(
    document: QuantityDocument,
    cx: &CompileContext<'_>,
) -> Result<QuantityPlan, CompileError> {
    match document {
        QuantityDocument::Fixed(qty) => Ok(QuantityPlan::Fixed(qty)),
        QuantityDocument::Progress(document) => {
            if document.progress.quest.is_empty() || document.progress.flag.is_empty() {
                return Err(CompileError::code("invalid-quantity"));
            }
            cx.quests
                .quest(&document.progress.quest)
                .map_err(|_| CompileError::code("unresolved-quest"))?;
            if cx.path.0.as_ref() != document.progress.quest {
                return Err(CompileError::code("foreign-progress-quest"));
            }
            let flag = FactKey::new(&document.progress.flag);
            if !cx
                .progress
                .flags
                .iter()
                .any(|candidate| candidate.flag == flag && candidate.count.is_some())
            {
                return Err(CompileError::code("unresolved-progress-count"));
            }
            let minus_item = document
                .minus_item
                .as_deref()
                .map(|alias| item_id(cx, alias))
                .transpose()?;
            Ok(QuantityPlan::Progress {
                quest: FactKey::new(&document.progress.quest),
                flag,
                minus_item,
            })
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct ItemQty {
    /// Symbolic item config name.
    pub(super) obj: String,
    /// Held target for `withdraw`: the final backpack count, not a count to
    /// take, so items already held are not withdrawn again and a backpack at
    /// or above it completes without a withdrawal. Ignored by `deposit`, which
    /// deposits every held row of the item. Omitted uses 1 and values below 1
    /// are rejected.
    #[serde(default = "one")]
    #[cfg_attr(feature = "path-schema", schemars(range(min = 1)))]
    pub(super) qty: i32,
}
pub(super) fn one() -> i32 {
    1
}
