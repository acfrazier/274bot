use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};

use super::super::config_377::{DecodeError377, DecodeErrorKind377, Reader377};
use super::script::{walk_script_words, ScriptParseError377};
use super::IfType377;

/// The three static layer values changed by `Component.decode` client codes.
///
/// Java names these fields `field728`, `field737` and `field759`. The archive
/// retains scan-time decode order, then updates them again on first `get` and
/// each post-unload decode; cached hits have no decode side effect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientCodeLayers377 {
    pub field_728: i32,
    pub field_737: i32,
    pub field_759: i32,
}

impl Default for ClientCodeLayers377 {
    fn default() -> Self {
        Self {
            field_728: -1,
            field_737: -1,
            field_759: -1,
        }
    }
}

impl ClientCodeLayers377 {
    fn apply(&mut self, component: &IfType377) {
        match component.client_code {
            600 => self.field_728 = component.layer,
            650 => self.field_737 = component.layer,
            655 => self.field_759 = component.layer,
            _ => {}
        }
    }
}

/// Statistics collected while scanning every component record.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct InterfaceScanStats377 {
    pub declared_total: usize,
    pub record_count: usize,
    pub occupied_slots: usize,
    pub input_bytes: usize,
    /// Sum of the Java-saved layer prefix plus body for the final record at
    /// each populated slot. The source archive itself is retained once.
    pub saved_record_bytes: usize,
    /// Counts every parsed record, including duplicate IDs that Java overwrites.
    pub component_type_counts: BTreeMap<i32, usize>,
    pub script_count: usize,
    pub script_word_count: usize,
    pub script_opcode_counts: BTreeMap<i32, usize>,
    pub unknown_script_opcode_counts: BTreeMap<i32, usize>,
    pub malformed_script_count: usize,
}

fn count_script_words(stats: &mut InterfaceScanStats377, words: &[i32]) {
    stats.script_count += 1;
    stats.script_word_count += words.len();
    match walk_script_words(words, |opcode, _, _| {
        *stats.script_opcode_counts.entry(opcode as i32).or_default() += 1;
    }) {
        Ok(()) => {}
        Err(ScriptParseError377::UnknownOpcode { opcode, .. }) => {
            *stats
                .unknown_script_opcode_counts
                .entry(opcode)
                .or_default() += 1;
            stats.malformed_script_count += 1;
        }
        Err(ScriptParseError377::TruncatedOperands { .. }) => {
            stats.malformed_script_count += 1;
        }
    }
}

fn record_component_stats(stats: &mut InterfaceScanStats377, component: &IfType377) {
    *stats
        .component_type_counts
        .entry(component.r#type)
        .or_default() += 1;
    if let Some(scripts) = &component.scripts {
        for words in scripts {
            count_script_words(stats, words);
        }
    }
    stats.record_count += 1;
}

fn finalize_scan_stats(stats: &mut InterfaceScanStats377, records: &[Option<InterfaceRecord377>]) {
    stats.occupied_slots = records.iter().filter(|record| record.is_some()).count();
    stats.saved_record_bytes = records
        .iter()
        .filter_map(Option::as_ref)
        .map(|record| record.payload.len() + 2)
        .sum();
}

fn read_record_header(
    reader: &mut Reader377<'_>,
    layer: &mut i32,
    declared_total: usize,
) -> Result<(i32, usize), DecodeError377> {
    let mut id = reader.g2()?;
    if id == 65_535 {
        *layer = reader.g2()?;
        id = reader.g2()?;
    }
    let slot = usize::try_from(id)
        .map_err(|_| reader.error(DecodeErrorKind377::InvalidValue("negative component ID")))?;
    if slot >= declared_total {
        return Err(reader.error(DecodeErrorKind377::InvalidValue(
            "component ID exceeds declared interface total",
        )));
    }
    Ok((id, slot))
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct RecordRuntime377 {
    decoded: Option<Arc<IfType377>>,
}

struct InterfaceRecord377 {
    id: i32,
    layer: i32,
    component_type: i32,
    payload: Range<usize>,
    runtime: Mutex<RecordRuntime377>,
}

/// Java's per-component `data[id]` value without copying the shared payload.
///
/// `as_java_bytes` materializes `[layer_hi, layer_lo, payload..]` only when a
/// caller requests the Java-compatible saved byte sequence.
pub struct SavedRecord377<'a> {
    pub layer: i32,
    payload: &'a [u8],
}

impl SavedRecord377<'_> {
    pub fn payload(&self) -> &[u8] {
        self.payload
    }

    pub fn byte_len(&self) -> usize {
        self.payload.len() + 2
    }

    pub fn as_java_bytes(&self) -> Vec<u8> {
        let layer = self.layer as u16;
        let mut bytes = Vec::with_capacity(self.byte_len());
        bytes.extend_from_slice(&layer.to_be_bytes());
        bytes.extend_from_slice(self.payload);
        bytes
    }
}

/// Fully scanned interface member with Java-compatible lazy definitions and
/// raw record ranges. Scan-time decoding reproduces Java `unpack` side effects;
/// the first `get` then decodes again, as Java's initially empty `types` array
/// requires. The source member backs every raw record; no per-record payload
/// copy is retained.
pub struct InterfaceArchive377 {
    data: Arc<[u8]>,
    records: Vec<Option<InterfaceRecord377>>,
    stats: InterfaceScanStats377,
    client_code_layers: Mutex<ClientCodeLayers377>,
}

impl InterfaceArchive377 {
    /// Copy one interface member once into an immutable shared backing buffer,
    /// decode every component as Java `unpack` does, then retain its sparse raw
    /// ranges and metadata for lazy `get` and layer unload/reload.
    pub fn scan(data: &[u8]) -> Result<Self, DecodeError377> {
        Self::scan_shared(Arc::from(data))
    }

    /// Scan an existing shared interface member without copying its bytes.
    pub fn scan_shared(data: Arc<[u8]>) -> Result<Self, DecodeError377> {
        let mut reader = Reader377::new(&data, "interface", 0);
        let declared_total = reader.g2()? as usize;
        let mut records: Vec<Option<InterfaceRecord377>> = Vec::with_capacity(declared_total);
        records.resize_with(declared_total, || None);
        let mut stats = InterfaceScanStats377 {
            declared_total,
            input_bytes: data.len(),
            ..InterfaceScanStats377::default()
        };
        let mut layer = -1;
        let mut client_code_layers = ClientCodeLayers377::default();

        while reader.pos < reader.data.len() {
            reader.record = stats.record_count;
            let (id, slot) = read_record_header(&mut reader, &mut layer, declared_total)?;
            let payload_start = reader.pos;
            let component = IfType377::decode(id, layer, &mut reader)?;
            let payload_end = reader.pos;
            client_code_layers.apply(&component);
            let component_type = component.r#type;
            record_component_stats(&mut stats, &component);

            records[slot] = Some(InterfaceRecord377 {
                id,
                layer,
                component_type,
                payload: payload_start..payload_end,
                runtime: Mutex::new(RecordRuntime377 { decoded: None }),
            });
        }
        reader.finish()?;
        finalize_scan_stats(&mut stats, &records);

        Ok(Self {
            data,
            records,
            stats,
            client_code_layers: Mutex::new(client_code_layers),
        })
    }

    pub fn declared_total(&self) -> usize {
        self.records.len()
    }

    pub fn occupied_slots(&self) -> usize {
        self.stats.occupied_slots
    }

    pub fn stats(&self) -> &InterfaceScanStats377 {
        &self.stats
    }

    /// The latest Java client-code layer values after scan or any lazy decode.
    pub fn client_code_layers(&self) -> ClientCodeLayers377 {
        lock_unpoisoned(&self.client_code_layers).clone()
    }

    /// Return the Java-saved record representation for one occupied slot.
    /// The returned view borrows the shared member until `as_java_bytes` is
    /// requested.
    pub fn saved_record(&self, id: i32) -> Option<SavedRecord377<'_>> {
        let slot = usize::try_from(id).ok()?;
        let record = self.records.get(slot)?.as_ref()?;
        Some(SavedRecord377 {
            layer: record.layer,
            payload: &self.data[record.payload.clone()],
        })
    }

    /// Java `Component.get(id)`: return its cached definition, or decode the
    /// saved raw record on first access and after `unload_layer`.
    pub fn get(&self, id: i32) -> Result<Option<Arc<IfType377>>, DecodeError377> {
        let Some((slot, record)) = self.resolve_record(id)? else {
            return Ok(None);
        };

        let mut runtime = lock_unpoisoned(&record.runtime);
        if let Some(component) = &runtime.decoded {
            return Ok(Some(Arc::clone(component)));
        }

        let component = self.decode_record(slot, record)?;
        runtime.decoded = Some(Arc::clone(&component));
        Ok(Some(component))
    }

    fn resolve_record(
        &self,
        id: i32,
    ) -> Result<Option<(usize, &InterfaceRecord377)>, DecodeError377> {
        let slot = usize::try_from(id).map_err(|_| DecodeError377 {
            table: "interface",
            record: 0,
            offset: 0,
            kind: DecodeErrorKind377::InvalidValue("negative component ID"),
        })?;
        let Some(record) = self.records.get(slot).and_then(Option::as_ref) else {
            if slot >= self.records.len() {
                return Err(DecodeError377 {
                    table: "interface",
                    record: slot,
                    offset: 0,
                    kind: DecodeErrorKind377::InvalidValue(
                        "component ID exceeds declared interface total",
                    ),
                });
            }
            return Ok(None);
        };
        Ok(Some((slot, record)))
    }

    fn decode_record(
        &self,
        slot: usize,
        record: &InterfaceRecord377,
    ) -> Result<Arc<IfType377>, DecodeError377> {
        let payload = &self.data[record.payload.clone()];
        let mut reader = Reader377::new(payload, "interface", slot);
        let component = IfType377::decode(record.id, record.layer as u16 as i32, &mut reader)?;
        reader.finish()?;
        if component.r#type != record.component_type {
            return Err(reader.error(DecodeErrorKind377::InvalidValue(
                "saved component type differs from scan metadata",
            )));
        }
        let component = Arc::new(component);
        lock_unpoisoned(&self.client_code_layers).apply(&component);
        Ok(component)
    }

    /// Java `Component.unloadCom(layer)`: ignore layer -1 and retain inventory
    /// components (type 2); clear only loaded matching component definitions.
    /// The loaded component's decoded layer is authoritative (the first
    /// unprefixed record decodes as 65535 even though its saved layer is -1).
    /// Raw saved bytes remain available for subsequent lazy `get` calls.
    pub fn unload_layer(&self, layer: i32) -> usize {
        if layer == -1 {
            return 0;
        }
        let mut unloaded = 0;
        for record in self.records.iter().filter_map(Option::as_ref) {
            let mut runtime = lock_unpoisoned(&record.runtime);
            let should_unload = match runtime.decoded.as_ref() {
                Some(component) => component.layer == layer && component.r#type != 2,
                None => false,
            };
            if should_unload {
                runtime.decoded = None;
                unloaded += 1;
            }
        }
        unloaded
    }
}
