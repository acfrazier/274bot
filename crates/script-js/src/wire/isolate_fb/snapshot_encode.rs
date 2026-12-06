//! `IsolateBuf` and the root-`Snapshot` encoder.

use super::snapshot_phases::encode_snapshot_masked_into;
use super::*;

/// One reusable FlatBuffer builder for isolate IPC. Each started JS slot
/// holds one on the host encode path and one on the V8 isolate thread:
/// `reset` keeps the backing allocation so a 50+ isolate wall does not
/// construct a new builder (or a JSON document) per PLAYER_INFO.
pub struct IsolateBuf {
    builder: FlatBufferBuilder<'static>,
}

impl Default for IsolateBuf {
    fn default() -> Self {
        Self::new()
    }
}

/// What a wake encode retains from the previous fingerprint.
pub struct WakeRetain {
    /// Force bank retransmission (a `NavWorld` identity change).
    pub force_banks: bool,
    /// Retain inventory only when the wake has no decoded inventory.
    pub preserve_inv: bool,
}

impl IsolateBuf {
    pub fn new() -> Self {
        let mut builder = FlatBufferBuilder::new();
        builder.force_defaults(true);
        Self { builder }
    }

    fn copy_finished(&self) -> Vec<u8> {
        self.builder.finished_data().to_vec()
    }

    /// Encode `input` as a root-`Snapshot` FlatBuffer carrying every field
    /// — the keyframe posted on Start / isolate spawn.
    pub fn encode_snapshot(&mut self, input: &SnapshotInput<'_>) -> Vec<u8> {
        self.encode_snapshot_with_native(input, NativeFactsInput::default())
    }

    pub fn encode_snapshot_with_native(
        &mut self,
        input: &SnapshotInput<'_>,
        native: NativeFactsInput<'_>,
    ) -> Vec<u8> {
        self.builder.reset();
        encode_snapshot_masked_into(&mut self.builder, input, &native, &DeltaMask::all());
        self.copy_finished()
    }

    /// Encode a delta snapshot: `tick` always; every other field only when
    /// it differs from `last` (all fields when `last` is `None` — the
    /// keyframe). Returns the encoded buffer and the fingerprint of what
    /// was just posted.
    pub fn encode_snapshot_delta(
        &mut self,
        last: Option<&SnapshotFingerprint>,
        input: &SnapshotInput<'_>,
        force_banks: bool,
    ) -> (Vec<u8>, SnapshotFingerprint) {
        self.encode_snapshot_delta_with_native(
            last,
            input,
            NativeFactsInput::default(),
            force_banks,
        )
    }

    pub fn encode_snapshot_delta_with_native(
        &mut self,
        last: Option<&SnapshotFingerprint>,
        input: &SnapshotInput<'_>,
        native: NativeFactsInput<'_>,
        force_banks: bool,
    ) -> (Vec<u8>, SnapshotFingerprint) {
        let (bytes, fingerprint, _) =
            self.encode_snapshot_delta_with_native_and_evidence(last, input, &native, force_banks);
        (bytes, fingerprint)
    }

    /// Encode a delta and report whether its mask contains a changed
    /// evidence field. Keyframes and forced retransmissions stay unchanged.
    pub(crate) fn encode_snapshot_delta_with_native_and_evidence(
        &mut self,
        last: Option<&SnapshotFingerprint>,
        input: &SnapshotInput<'_>,
        native: &NativeFactsInput<'_>,
        force_banks: bool,
    ) -> (Vec<u8>, SnapshotFingerprint, bool) {
        let mut fp = SnapshotFingerprint::from_input_with_native(input, *native);
        if let Some(previous) = last {
            fp.taking_damage = native.taking_damage.or(previous.taking_damage);
            if input.ingame && fp.door_crossing.is_none() {
                fp.door_crossing = previous.door_crossing;
            }
        }
        fp.collision = collision_fp(last.map(|prev| &prev.collision), native.collision);
        let (mask, evidence_changed) = match last {
            None => (DeltaMask::all(), false),
            Some(prev) => {
                let mask = DeltaMask::changed(prev, &fp, force_banks);
                let evidence_changed = mask.has_evidence_change(prev, &fp);
                (mask, evidence_changed)
            }
        };
        self.builder.reset();
        encode_snapshot_masked_into(&mut self.builder, input, native, &mask);
        (self.copy_finished(), fp, evidence_changed)
    }

    /// Wake posts do not observe the tick-only screen projection. Retain its
    /// fingerprint without copying it, so the next tick still detects changes.
    /// Inventory is retained only when the wake has no decoded inventory.
    pub fn encode_snapshot_wake_with_native(
        &mut self,
        last: Option<&mut SnapshotFingerprint>,
        input: &SnapshotInput<'_>,
        native: NativeFactsInput<'_>,
        retain: WakeRetain,
    ) -> (Vec<u8>, SnapshotFingerprint) {
        let (bytes, fingerprint, _) = self.encode_snapshot_wake_with_native_and_evidence(
            last,
            input,
            &native,
            retain.force_banks,
            retain.preserve_inv,
        );
        (bytes, fingerprint)
    }

    /// Encode a wake delta and report only evidence carried by its final
    /// mask, after wake-suppressed pages have been removed.
    pub(crate) fn encode_snapshot_wake_with_native_and_evidence(
        &mut self,
        last: Option<&mut SnapshotFingerprint>,
        input: &SnapshotInput<'_>,
        native: &NativeFactsInput<'_>,
        force_banks: bool,
        preserve_inv: bool,
    ) -> (Vec<u8>, SnapshotFingerprint, bool) {
        let Some(last) = last else {
            return self.encode_snapshot_delta_with_native_and_evidence(
                None,
                input,
                native,
                force_banks,
            );
        };
        let mut fp = SnapshotFingerprint::from_input_with_native(input, *native);
        fp.taking_damage = native.taking_damage.or(last.taking_damage);
        if input.ingame && fp.door_crossing.is_none() {
            fp.door_crossing = last.door_crossing;
        }
        fp.collision = collision_fp(Some(&last.collision), native.collision);
        let mut mask = DeltaMask::changed(last, &fp, force_banks);
        mask.npc_boxes = false;
        fp.npc_boxes = last.npc_boxes.take();
        if preserve_inv {
            mask.inv = false;
            mask.inv_size = false;
            fp.inv = std::mem::take(&mut last.inv);
            fp.inv_size = last.inv_size;
            mask.inv_ready = false;
            fp.inv_ready = last.inv_ready;
        }
        let evidence_changed = mask.has_evidence_change(last, &fp);
        self.builder.reset();
        encode_snapshot_masked_into(&mut self.builder, input, native, &mask);
        (self.copy_finished(), fp, evidence_changed)
    }

    /// Encode the tick's shim interact queue as a root-`InteractBatch`.
    pub fn encode_interact_batch(&mut self, reqs: &[script::interact::InteractReq]) -> Vec<u8> {
        self.builder.reset();
        encode_interact_batch_into(&mut self.builder, reqs);
        self.copy_finished()
    }

    /// Encode one complete seat batch after validating all reservation bounds.
    pub fn encode_seat_interact_batch(
        &mut self,
        input: &SeatInteractBatchInput<'_>,
    ) -> Result<Vec<u8>, String> {
        self.builder.reset();
        encode_seat_interact_batch_into(&mut self.builder, input)?;
        Ok(self.copy_finished())
    }
}

/// Encode `input` as a root-`Snapshot` FlatBuffer carrying every field —
/// the keyframe posted on Start / isolate spawn. Tests and one-shot
/// callers; the live path uses [`IsolateBuf`].
pub fn encode_snapshot(input: &SnapshotInput<'_>) -> Vec<u8> {
    IsolateBuf::new().encode_snapshot(input)
}

pub fn encode_snapshot_with_native(
    input: &SnapshotInput<'_>,
    native: NativeFactsInput<'_>,
) -> Vec<u8> {
    IsolateBuf::new().encode_snapshot_with_native(input, native)
}

/// Encode a delta snapshot: `tick` always; every other field only when it
/// differs from `last` (all fields when `last` is `None` — the keyframe).
/// Omitted tables are absent from the buffer, never empty: the isolate
/// keeps its last JS values for them. Packed `banks` are carried on the
/// keyframe and when `force_banks` even if the stand list is unchanged
/// (a `NavWorld` identity change). Returns the encoded buffer and the
/// fingerprint of what was just posted — the caller stores it as the new
/// `last` (per-slot, reset on Start). Tests and one-shot callers; the
/// live path uses [`IsolateBuf`].
pub fn encode_snapshot_delta(
    last: Option<&SnapshotFingerprint>,
    input: &SnapshotInput<'_>,
    force_banks: bool,
) -> (Vec<u8>, SnapshotFingerprint) {
    IsolateBuf::new().encode_snapshot_delta(last, input, force_banks)
}

pub fn encode_snapshot_delta_with_native(
    last: Option<&SnapshotFingerprint>,
    input: &SnapshotInput<'_>,
    native: NativeFactsInput<'_>,
    force_banks: bool,
) -> (Vec<u8>, SnapshotFingerprint) {
    IsolateBuf::new().encode_snapshot_delta_with_native(last, input, native, force_banks)
}
