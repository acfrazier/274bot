//! Document phases: select each candidate Path, read and parse it, compile it
//! against the selected facts, retain its bytes, then reduce the rows and the
//! report.

use super::super::super::compile;
use super::RegistryPreparationPhase as Phase;
use super::*;

impl<'a> RegistryPreparation<'a> {
    /// Run the document-level phase the registry is in.
    pub(super) fn step_document(
        &mut self,
        worker: &mut FamilyPreparation,
    ) -> Result<(), CompileError> {
        match self.phase {
            Phase::PrepareDocument => self.prepare_document(),
            Phase::BuildBaseRows => self.build_base_rows(),
            Phase::ReadDocument => self.read_document()?,
            Phase::ParseDocument => self.parse_document()?,
            Phase::PrepareGatheringFamily => self.prepare_gathering_family(worker)?,
            Phase::CompileDocument => self.compile_document()?,
            Phase::ReduceRows => self.reduce_rows(),
            Phase::BuildReport => self.build_report(),
            _ => unreachable!("index phases are stepped by the index module"),
        }
        Ok(())
    }

    fn prepare_document(&mut self) {
        let Some(id) = self.ordered.get(self.document_position).cloned() else {
            self.finish_document_list();
            return;
        };
        let bundled = self
            .index
            .as_ref()
            .expect("combined index is prepared")
            .paths
            .iter()
            .any(|row| row.id == id);
        if !bundled && self.combined_index_full() {
            self.skip_too_many_paths(&id);
            return;
        }
        let authored = self.folder_index_row(&id).cloned();
        let draft = ReleasePath {
            id: id.clone(),
            file: Some(format!("{id}.json")),
            name: None,
            unavailable: None,
            status: authored.as_ref().and_then(|row| row.status),
        };
        if self.omitted_indexed.contains(&id) {
            self.record_omitted_document(&id, bundled, authored.as_ref(), draft);
            return;
        }
        if let Some(row) = authored
            .as_ref()
            .filter(|row| row.file.is_none() && !self.candidates.contains_key(&id))
            .cloned()
        {
            if !bundled {
                self.push_combined_row(row);
            }
            self.skip_document();
            return;
        }
        self.start_pending_document(id, bundled, authored, draft);
    }

    /// Every ordered candidate is handled: finish the diagnostics and start
    /// the bundled base rows.
    fn finish_document_list(&mut self) {
        let (diagnostics, count) =
            std::mem::take(&mut self.diagnostics).finish(&self.source.folder);
        self.final_diagnostics = diagnostics;
        self.diagnostic_count = count;
        self.rows = Vec::with_capacity(bundled_index_for(self.base_revision).paths.len());
        self.base_row_position = 0;
        self.phase = Phase::BuildBaseRows;
    }

    fn combined_index_full(&self) -> bool {
        self.index
            .as_ref()
            .expect("combined index is prepared")
            .paths
            .len()
            >= MAX_REGISTRY_ROWS
    }

    fn skip_too_many_paths(&mut self, id: &str) {
        let path = self.source.folder.join(format!("{id}.json"));
        self.diagnostics.push(|| {
            diagnostic(
                &path,
                "too-many-paths",
                "Combined registry contains more than 256 rows",
            )
        });
        self.skip_document();
    }

    fn record_omitted_document(
        &mut self,
        id: &str,
        bundled: bool,
        authored: Option<&ReleasePath>,
        mut draft: ReleasePath,
    ) {
        if !bundled {
            draft.name = Some(
                authored
                    .and_then(|row| row.name.clone())
                    .unwrap_or_else(|| id.to_owned()),
            );
            draft.unavailable = Some("Omitted by the 256-file filename-sorted cap".into());
            self.push_combined_row(draft);
        }
        self.skip_document();
    }

    fn start_pending_document(
        &mut self,
        id: String,
        bundled: bool,
        authored: Option<ReleasePath>,
        draft: ReleasePath,
    ) {
        let path = self
            .candidates
            .get(&id)
            .cloned()
            .unwrap_or_else(|| self.source.folder.join(format!("{id}.json")));
        self.pending = Some(PendingDocument {
            id,
            path,
            bundled,
            draft,
            authored_unavailable: authored.and_then(|row| row.unavailable),
            reader: None,
            bytes: None,
            document: None,
            gathering: None,
        });
        self.phase = Phase::ReadDocument;
    }

    fn push_combined_row(&mut self, row: ReleasePath) {
        self.index
            .as_mut()
            .expect("combined index is prepared")
            .paths
            .push(row);
    }

    fn skip_document(&mut self) {
        self.document_position += 1;
        self.completed_documents += 1;
    }

    fn folder_index_row(&self, id: &str) -> Option<&ReleasePath> {
        self.folder_index
            .as_ref()?
            .paths
            .iter()
            .find(|row| row.id == id)
    }

    fn build_base_rows(&mut self) {
        if let Some(entry) = bundled_index_for(self.base_revision)
            .paths
            .get(self.base_row_position)
        {
            self.rows.push(bundled_row_for(self.base_revision, entry));
            self.base_row_position += 1;
        } else {
            self.phase = Phase::ReduceRows;
        }
    }

    fn read_document(&mut self) -> Result<(), CompileError> {
        let needs_open = self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.reader.is_none() && pending.bytes.is_none());
        if needs_open {
            let path = self
                .pending
                .as_ref()
                .expect("document is selected")
                .path
                .clone();
            match open_bounded(&path) {
                Ok(reader) => {
                    self.pending.as_mut().expect("document is selected").reader = Some(reader);
                }
                Err(error) => self.finish_document(Err(error))?,
            }
            return Ok(());
        }
        let result = self
            .pending
            .as_mut()
            .expect("document is selected")
            .reader
            .as_mut()
            .expect("document reader is open")
            .read_chunk();
        match result {
            Ok(Some(bytes)) => {
                let pending = self.pending.as_mut().expect("document is selected");
                pending.reader = None;
                pending.bytes = Some(Arc::new(bytes));
                self.phase = Phase::ParseDocument;
            }
            Ok(None) => {}
            Err(error) => self.finish_document(Err(error))?,
        }
        Ok(())
    }

    fn parse_document(&mut self) -> Result<(), CompileError> {
        let pending = self.pending.as_mut().expect("document is selected");
        let bytes = Arc::clone(pending.bytes.as_ref().expect("document bytes were read"));
        let document = serde_json::from_slice::<PathDocument>(bytes.as_slice())
            .map_err(|error| CompileError::code("invalid-json").with_detail(error.to_string()))
            .and_then(|document| {
                if document.id.0.as_ref() != pending.id {
                    Err(CompileError::code("path-id-mismatch")
                        .with_path(document.id)
                        .with_detail(format!(
                            "Filename id {:?} differs from document id",
                            pending.id
                        )))
                } else {
                    Ok(document)
                }
            });
        match document {
            Ok(document) => {
                let needs_gathering = document_uses_gathering(&document);
                self.pending
                    .as_mut()
                    .expect("document is selected")
                    .document = Some(document);
                self.phase = if needs_gathering {
                    Phase::PrepareGatheringFamily
                } else {
                    Phase::CompileDocument
                };
            }
            Err(error) => self.finish_document(Err(error))?,
        }
        Ok(())
    }

    fn prepare_gathering_family(
        &mut self,
        worker: &mut FamilyPreparation,
    ) -> Result<(), CompileError> {
        let result = {
            let pending = self.pending.as_ref().expect("document is selected");
            compile::prepare_gathering(
                pending.document.as_ref().expect("document was parsed"),
                self.selected.get(),
                worker,
            )
        };
        match result {
            Ok(gathering) => {
                self.pending
                    .as_mut()
                    .expect("document is selected")
                    .gathering = gathering;
                self.phase = Phase::CompileDocument;
            }
            Err(error) => self.finish_document(Err(error))?,
        }
        Ok(())
    }

    fn compile_document(&mut self) -> Result<(), CompileError> {
        let zones = self.nav.as_ref().and_then(NavLease::zones).or(self.zones);
        match self.validate_pending(zones) {
            Ok(()) => {
                let pending = self.pending.as_mut().expect("document is selected");
                let document = pending.document.as_mut().expect("document was parsed");
                let folder_document = FolderDocument {
                    bytes: Arc::clone(pending.bytes.as_ref().expect("document bytes were read")),
                    display: std::mem::take(&mut document.display_name),
                };
                self.finish_document(Ok(folder_document))?;
            }
            Err(error) => self.finish_document(Err(error))?,
        }
        Ok(())
    }

    /// Compile the pending document against the selected facts without
    /// retaining the output. A partnered document must compile for every gang.
    fn validate_pending(&self, zones: Option<ZoneTableView<'a>>) -> Result<(), CompileError> {
        let pending = self.pending.as_ref().expect("document is selected");
        let bytes = pending.bytes.as_ref().expect("document bytes were read");
        let document = pending.document.as_ref().expect("document was parsed");
        let gathering = pending.gathering.clone();
        let digest = compile::digest_bytes(bytes.as_slice());
        // Validation judges the document's own content: operator loadout rows
        // only override a compiled kit by name at a slot's compile, so none
        // are consulted here.
        let operator = crate::local_state::OperatorLoadouts::absent();
        let Some(partner) = &document.partner else {
            return compile::compile_uncached(
                document,
                digest,
                compile::CompileInputs {
                    selected: self.selected.get(),
                    quests: self.quests.get(),
                    gathering,
                    gang: None,
                    operator: &operator,
                    zones,
                },
            )
            .map(|_| ());
        };
        for role in &partner.roles {
            compile::compile_uncached(
                document,
                digest,
                compile::CompileInputs {
                    selected: self.selected.get(),
                    quests: self.quests.get(),
                    gathering: gathering.clone(),
                    gang: Some(role.gang),
                    operator: &operator,
                    zones,
                },
            )
            .map(|_| ())
            .map_err(|mut error| {
                let detail = format!(
                    "gang {:?}: {}",
                    role.gang,
                    error.detail.as_deref().unwrap_or("Path validation failed")
                );
                if error.role.is_none() {
                    error.role = Some(role.id.clone());
                }
                error.with_detail(detail)
            })?;
        }
        Ok(())
    }

    fn finish_document(
        &mut self,
        result: Result<FolderDocument, CompileError>,
    ) -> Result<(), CompileError> {
        let mut pending = self.pending.take().expect("document is selected");
        match result {
            Ok(document) => self.retain_document(&mut pending, document)?,
            Err(error) => {
                let issue = PathDiagnostic {
                    file: pending.path,
                    error,
                };
                if !pending.bundled {
                    pending.draft.name = Some(
                        self.folder_index_row(&pending.id)
                            .and_then(|row| row.name.clone())
                            .unwrap_or_else(|| pending.id.clone()),
                    );
                    pending.draft.unavailable = Some(issue.to_string());
                }
                self.diagnostics.push(move || issue);
            }
        }
        if !pending.bundled {
            self.push_combined_row(pending.draft);
        }
        self.document_position += 1;
        self.completed_documents += 1;
        self.phase = Phase::PrepareDocument;
        Ok(())
    }

    /// Retain a compiled document's bytes within the registry bound, and
    /// record its display name when the authored row is unavailable.
    fn retain_document(
        &mut self,
        pending: &mut PendingDocument,
        document: FolderDocument,
    ) -> Result<(), CompileError> {
        let retained = self
            .retained_document_bytes
            .checked_add(document.bytes.len())
            .filter(|bytes| *bytes <= MAX_RETAINED_FOLDER_DOCUMENT_BYTES)
            .ok_or_else(|| {
                CompileError::code("registry-retention-limit").with_detail(format!(
                    "Folder documents exceed the {}-byte retained registry bound",
                    MAX_RETAINED_FOLDER_DOCUMENT_BYTES
                ))
            })?;
        self.retained_document_bytes = retained;
        if let Some(reason) = pending.authored_unavailable.as_ref() {
            pending.draft.name = Some(document.display.clone());
            pending.draft.unavailable = Some(reason.clone());
        }
        self.documents.insert(pending.id.clone(), document);
        Ok(())
    }

    fn reduce_rows(&mut self) {
        let index = self.index.as_ref().expect("combined index is prepared");
        let Some(entry) = index.paths.get(self.row_position) else {
            self.report = format!(
                "Reload Paths: {} folder documents, {} registry rows, {} validation errors ({})",
                self.documents.len(),
                index.paths.len(),
                self.diagnostic_count,
                self.source.folder.display()
            );
            self.phase = Phase::BuildReport;
            return;
        };
        let source = classify_source(self.base_revision, &entry.id, index, &self.documents);
        self.row_position += 1;
        if source == PathSource::Bundled && entry.unavailable.is_none() {
            return;
        }
        let row = self.path_row(entry, source);
        if let Some(position) = self.rows.iter().position(|row| row.id == entry.id) {
            self.rows[position] = row;
        } else {
            self.rows.push(row);
        }
    }

    /// The registry row for one reduced entry: its label carries the display
    /// name, the source, and the unavailable and draft markers.
    fn path_row(&self, entry: &ReleasePath, source: PathSource) -> PathRow {
        let display = self
            .documents
            .get(&entry.id)
            .map(|document| document.display.as_str())
            .or(entry.name.as_deref())
            .unwrap_or(&entry.id);
        let mut label = if source == PathSource::Bundled {
            display.to_owned()
        } else {
            format!("{display} [{}]", source.label())
        };
        if let Some(reason) = &entry.unavailable {
            label.push_str(&format!(" — {reason}"));
        }
        if entry.status == Some(ReleasePathStatus::Draft) && source != PathSource::Draft {
            label.push_str(" [draft]");
        }
        PathRow {
            id: entry.id.clone(),
            label,
            unavailable: entry.unavailable.clone(),
            source,
            status: entry.status,
        }
    }

    fn build_report(&mut self) {
        if let Some(issue) = self.final_diagnostics.get(self.report_position) {
            self.report.push('\n');
            self.report.push_str(&issue.to_string());
            self.report_position += 1;
        } else {
            let index = self.index.take().expect("combined index is prepared");
            self.registry = Some(PathRegistry::Folder(Arc::new(FolderPaths {
                base_revision: self.base_revision,
                index,
                documents: std::mem::take(&mut self.documents),
                rows: std::mem::take(&mut self.rows),
                diagnostics: std::mem::take(&mut self.final_diagnostics),
                report: Some(std::mem::take(&mut self.report).into()),
            })));
            self.phase = Phase::Complete;
        }
    }
}
