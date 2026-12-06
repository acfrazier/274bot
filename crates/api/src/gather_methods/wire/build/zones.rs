//! The zones phase: each wire zone becomes a `ZoneRule` and every method
//! learns which zone indices cover it.

use crate::gather_methods::catalog::{MethodExtra, ZoneEffect, ZoneRule};
use crate::gather_methods::wire::decoder::Decoder;
use crate::gather_methods::wire::invalid;
use crate::gather_methods::wire::types::EffectWire;
use crate::gather_methods::wire::types2::ZoneWire;
use crate::selected::FactError;
use std::collections::HashMap;
use std::sync::Arc;

impl Decoder {
    pub(super) fn build_zones(
        &mut self,
        wires: Vec<ZoneWire>,
        by_id: &HashMap<Arc<str>, usize>,
        extras: &mut [MethodExtra],
    ) -> Result<Vec<ZoneRule>, FactError> {
        let mut zones: Vec<ZoneRule> = Vec::with_capacity(wires.len());
        let mut method_zones: Vec<Vec<u16>> = vec![Vec::new(); extras.len()];
        for wire in wires {
            let index = u16::try_from(zones.len()).map_err(|_| invalid("too many zone rules"))?;
            if wire.min_x > wire.max_x || wire.min_z > wire.max_z {
                return Err(invalid("zone rectangle is inverted"));
            }
            for name in &wire.methods {
                let at = *by_id
                    .get(name.as_str())
                    .ok_or_else(|| invalid(format!("zone names unknown method {name}")))?;
                method_zones[at].push(index);
            }
            zones.push(self.zone_rule(wire)?);
        }
        for (extra, indices) in extras.iter_mut().zip(method_zones) {
            extra.zones = indices.into_boxed_slice();
        }
        Ok(zones)
    }

    fn zone_rule(&mut self, wire: ZoneWire) -> Result<ZoneRule, FactError> {
        Ok(ZoneRule {
            level: wire.level,
            min_x: wire.min_x,
            min_z: wire.min_z,
            max_x: wire.max_x,
            max_z: wire.max_z,
            effect: match wire.effect {
                EffectWire::YieldIntercepted => ZoneEffect::YieldIntercepted,
                EffectWire::ProductSubstituted => ZoneEffect::ProductSubstituted,
                EffectWire::StateGated => ZoneEffect::StateGated,
            },
            sources: self.spans(&wire.sources)?,
        })
    }
}
