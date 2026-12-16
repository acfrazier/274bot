use super::*;

pub(in crate::scenario_luau) fn update_inventory_receipt(
    baseline: &ScenarioObserveWatermark,
    current: &ScenarioObserveWatermark,
    events: &[Option<AppliedEvent>],
    expected_item_id: Option<i32>,
    scope: Option<InventoryScope>,
    destination: &mut Option<InventoryObservation>,
) -> Result<(), String> {
    for applied in events.iter().flatten() {
        let (stamp, component, slot, item_id, count, form) = match &applied.event {
            DecodedDomainEvent::InventoryMarker {
                stamp,
                component,
                form,
            } => (stamp, *component, None, None, None, *form),
            DecodedDomainEvent::InventorySlot {
                stamp,
                component,
                slot,
                item_id,
                count,
                form,
            } => (
                stamp,
                *component,
                Some(*slot),
                *item_id,
                Some(*count),
                *form,
            ),
            _ => continue,
        };
        let form = match form {
            InventoryForm::Full => "full",
            InventoryForm::Partial => "partial",
            InventoryForm::StopTransmit => continue,
        };
        if scope.is_some_and(|expected| applied.inventory_scope != Some(expected)) {
            continue;
        }
        if expected_item_id.is_some_and(|expected| item_id != Some(expected)) {
            continue;
        }
        let Some(receipt) = fresh_domain_receipt(baseline, current, applied, stamp, true)? else {
            continue;
        };
        let candidate = InventoryObservation {
            receipt,
            component,
            slot,
            item_id,
            count,
            form,
        };
        if is_newer(receipt, destination.as_ref().map(|old| old.receipt)) {
            *destination = Some(candidate);
        }
    }
    Ok(())
}

pub(in crate::scenario_luau) fn update_stat_receipt(
    baseline: &ScenarioObserveWatermark,
    current: &ScenarioObserveWatermark,
    events: &[Option<AppliedEvent>],
    skill_id: i32,
    destination: &mut Option<StatObservation>,
) -> Result<(), String> {
    for applied in events.iter().flatten() {
        let DecodedDomainEvent::Stat {
            stamp,
            skill: observed_skill,
            current_level,
            wire_xp,
        } = &applied.event
        else {
            continue;
        };
        if *observed_skill != skill_id {
            continue;
        }
        let Some(receipt) = fresh_domain_receipt(baseline, current, applied, stamp, true)? else {
            continue;
        };
        let candidate = StatObservation {
            receipt,
            skill_id: *observed_skill,
            current_level: *current_level,
            wire_xp: *wire_xp,
        };
        if is_newer(receipt, destination.as_ref().map(|old| old.receipt)) {
            *destination = Some(candidate);
        }
    }
    Ok(())
}

pub(in crate::scenario_luau) fn update_varp_receipt(
    baseline: &ScenarioObserveWatermark,
    current: &ScenarioObserveWatermark,
    events: &[Option<AppliedEvent>],
    varp_id: i32,
    destination: &mut Option<VarpObservation>,
    require_source: bool,
) -> Result<(), String> {
    for applied in events.iter().flatten() {
        let DecodedDomainEvent::Varp {
            stamp, id, value, ..
        } = &applied.event
        else {
            continue;
        };
        if *id != varp_id {
            continue;
        }
        let Some(receipt) =
            fresh_domain_receipt(baseline, current, applied, stamp, require_source)?
        else {
            continue;
        };
        let candidate = VarpObservation {
            receipt,
            id: *id,
            value: *value,
        };
        if is_newer(receipt, destination.as_ref().map(|old| old.receipt)) {
            *destination = Some(candidate);
        }
    }
    Ok(())
}

pub(in crate::scenario_luau) fn fresh_domain_receipt(
    baseline: &ScenarioObserveWatermark,
    current: &ScenarioObserveWatermark,
    applied: &AppliedEvent,
    stamp: &client_adapter::scenario_observe::DecodedDomainStamp,
    require_source: bool,
) -> Result<Option<DomainReceipt>, String> {
    if applied.session != baseline.session || stamp.client_session != baseline.client_session {
        return Err("fixture observer returned an event from a different session".into());
    }
    if stamp.application_serial > current.application_serial
        || stamp.source_serial > current.source_serial
    {
        return Err("fixture observer returned an event beyond its current watermark".into());
    }
    if stamp.application_serial <= baseline.application_serial
        || (require_source && stamp.source_serial <= baseline.source_serial)
    {
        return Ok(None);
    }
    Ok(Some(DomainReceipt {
        source_serial: stamp.source_serial,
        application_serial: stamp.application_serial,
        application_order: stamp.application_order,
    }))
}

pub(in crate::scenario_luau) fn is_newer(
    candidate: DomainReceipt,
    current: Option<DomainReceipt>,
) -> bool {
    current.is_none_or(|old| {
        (candidate.application_serial, candidate.application_order)
            > (old.application_serial, old.application_order)
    })
}

pub(in crate::scenario_luau) fn receipt_json(receipt: &InventoryObservation) -> Value {
    inventory_receipt_json(receipt)
}

pub(in crate::scenario_luau) fn inventory_receipt_json(receipt: &InventoryObservation) -> Value {
    json!({
        "source_serial": receipt.receipt.source_serial,
        "application_serial": receipt.receipt.application_serial,
        "application_order": receipt.receipt.application_order,
        "component": receipt.component,
        "slot": receipt.slot,
        "item_id": receipt.item_id,
        "count": receipt.count,
        "form": receipt.form,
    })
}

pub(in crate::scenario_luau) fn stat_receipt_json(receipt: &StatObservation) -> Value {
    json!({
        "source_serial": receipt.receipt.source_serial,
        "application_serial": receipt.receipt.application_serial,
        "application_order": receipt.receipt.application_order,
        "skill_id": receipt.skill_id,
        "current_level": receipt.current_level,
        "wire_xp": receipt.wire_xp,
    })
}

pub(in crate::scenario_luau) fn varp_receipt_json(receipt: &VarpObservation) -> Value {
    json!({
        "source_serial": receipt.receipt.source_serial,
        "application_serial": receipt.receipt.application_serial,
        "application_order": receipt.receipt.application_order,
        "varp_id": receipt.id,
        "value": receipt.value,
    })
}
