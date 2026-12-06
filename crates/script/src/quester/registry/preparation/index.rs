//! Index phases: read the folder `index.json`, merge its rows into the
//! candidate set, order the candidates, and seed the combined index with the
//! bundled rows.

use super::super::super::queue::validate_index;
use super::RegistryPreparationPhase as Phase;
use super::*;

impl RegistryPreparation<'_> {
    /// Run the index-level phase the registry is in.
    pub(super) fn step_index(&mut self) -> Result<(), CompileError> {
        match self.phase {
            Phase::BuildQuestCatalog => self.build_quest_catalog()?,
            Phase::CheckRevision => self.check_revision()?,
            Phase::ScanFolder => self.scan_folder()?,
            Phase::ReadIndex => self.read_index(),
            Phase::ParseIndex => self.parse_index(),
            Phase::MergeIndex => self.merge_index()?,
            Phase::CollectCandidates => self.collect_candidates(),
            Phase::OrderCandidates => self.order_candidates(),
            Phase::BuildBaseIndex => self.build_base_index(),
            _ => unreachable!("document phases are stepped by the documents module"),
        }
        Ok(())
    }

    fn read_index(&mut self) {
        if !self.index_opened {
            self.index_opened = true;
            let path = self.source.folder.join("index.json");
            if !path.exists() {
                self.phase = Phase::MergeIndex;
                return;
            }
            match open_bounded(&path) {
                Ok(reader) => self.index_reader = Some(reader),
                Err(error) => {
                    self.push_index_diagnostic(error);
                    self.phase = Phase::MergeIndex;
                }
            }
            return;
        }
        let Some(result) = self.index_reader.as_mut().map(BoundedRead::read_chunk) else {
            self.phase = Phase::MergeIndex;
            return;
        };
        match result {
            Ok(Some(bytes)) => {
                self.index_reader = None;
                self.index_bytes = Some(bytes);
                self.phase = Phase::ParseIndex;
            }
            Ok(None) => {}
            Err(error) => {
                self.index_reader = None;
                self.push_index_diagnostic(error);
                self.phase = Phase::MergeIndex;
            }
        }
    }

    fn parse_index(&mut self) {
        let bytes = self.index_bytes.take().expect("index bytes were read");
        match parse_folder_index(&bytes) {
            Ok(index) => self.folder_index = Some(index),
            Err(error) => self.push_index_diagnostic(error),
        }
        self.phase = Phase::MergeIndex;
    }

    fn merge_index(&mut self) -> Result<(), CompileError> {
        let Some((id, file)) = self
            .folder_index
            .as_ref()
            .and_then(|index| index.paths.get(self.index_row_position))
            .map(|row| (row.id.clone(), row.file.clone()))
        else {
            self.candidate_ids = Vec::with_capacity(self.candidates.len());
            self.phase = Phase::CollectCandidates;
            return Ok(());
        };
        self.index_row_position += 1;
        if !valid_id(&id)
            || file
                .as_deref()
                .is_some_and(|file| file != format!("{id}.json"))
        {
            let path = self.source.folder.join("index.json");
            self.diagnostics.push(|| {
                diagnostic(
                    &path,
                    "invalid-index-row",
                    format!("{id} must use <id>.json in this folder"),
                )
            });
            return Ok(());
        }
        self.ordered.push(id.clone());
        if let Some(file) = file {
            let path = self.source.folder.join(file);
            if !self.candidates.contains_key(&id) {
                if self.omitted_candidates > 0 && path.is_file() {
                    self.omitted_indexed.insert(id);
                } else {
                    if self.candidates.len() >= MAX_REGISTRY_CANDIDATES {
                        return Err(CompileError::code("registry-candidate-limit")
                            .with_detail("Folder registry candidate bound exceeded"));
                    }
                    self.candidates.insert(id, path);
                }
            }
        }
        Ok(())
    }

    fn collect_candidates(&mut self) {
        let id = self
            .candidates
            .iter()
            .nth(self.candidate_copy_position)
            .map(|(id, _)| id.clone());
        if let Some(id) = id {
            self.candidate_ids.push(id);
            self.candidate_copy_position += 1;
        } else {
            self.phase = Phase::OrderCandidates;
        }
    }

    fn order_candidates(&mut self) {
        let Some(id) = self.candidate_ids.get(self.candidate_position) else {
            self.total_documents = Some(self.ordered.len());
            self.index = Some(ReleaseIndex {
                schema: bundled_index_for(self.base_revision).schema,
                paths: Vec::with_capacity(MAX_REGISTRY_ROWS),
            });
            self.base_index_position = 0;
            self.phase = Phase::BuildBaseIndex;
            return;
        };
        if !self.ordered.contains(id) {
            self.ordered.push(id.clone());
        }
        self.candidate_position += 1;
    }

    fn build_base_index(&mut self) {
        let Some(row) = bundled_index_for(self.base_revision)
            .paths
            .get(self.base_index_position)
        else {
            self.phase = Phase::PrepareDocument;
            return;
        };
        self.index
            .as_mut()
            .expect("combined index is initialized")
            .paths
            .push(row.clone());
        self.base_index_position += 1;
    }
}

/// Decode and validate the folder `index.json` bytes.
fn parse_folder_index(bytes: &[u8]) -> Result<ReleaseIndex, CompileError> {
    let index = serde_json::from_slice::<ReleaseIndex>(bytes)
        .map_err(|error| CompileError::code("invalid-index").with_detail(error.to_string()))?;
    validate_index(&index)
        .map_err(|error| CompileError::code("invalid-index").with_detail(error.to_string()))?;
    Ok(index)
}
