//! Script runtime settings: the stored document's decoding, its canonical bytes
//! and the row checks both directions share.

use super::*;

#[derive(Debug, Serialize, Deserialize)]
struct ScriptRuntimeSettingsDocument {
    schema_version: u32,
    profile: String,
    account: String,
    revision: i32,
    content: String,
    rows: Vec<ScriptRuntimeSettingDocumentRow>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ScriptRuntimeSettingDocumentRow {
    namespace: String,
    key: String,
    raw: String,
}

#[derive(Serialize)]
struct ScriptRuntimeSettingsWriteDocument<'a> {
    schema_version: u32,
    profile: &'a str,
    account: &'a str,
    revision: i32,
    content: &'a str,
    rows: Vec<ScriptRuntimeSettingsWriteRow<'a>>,
}

#[derive(Serialize)]
struct ScriptRuntimeSettingsWriteRow<'a> {
    namespace: &'a str,
    key: &'a str,
    raw: &'a str,
}

fn script_runtime_settings_identity(
    profile: &str,
    account: &str,
    revision: i32,
    content: &str,
) -> Result<DomainIdentity, ReadError> {
    let account =
        AccountKey::try_new(profile, account).map_err(|_| ReadError::ScriptSettingsIdentity)?;
    let revision = match revision {
        274 => client_adapter::io::ClientRevision::R274,
        289 => client_adapter::io::ClientRevision::R289,
        377 => client_adapter::io::ClientRevision::R377,
        _ => return Err(ReadError::ScriptSettingsScope),
    };
    let scope =
        ContentScope::try_new(revision, content).map_err(|_| ReadError::ScriptSettingsScope)?;
    Ok(DomainIdentity::new(
        LocalStateDomain::ScriptRuntimeSettings,
        account,
        scope,
    ))
}

/// Uses the shared JSON parser and maps its duplicate finding into this
/// store's refusal category.
fn value_and_duplicate_fields(raw: &str) -> Result<(Value, Option<ReadError>), ReadError> {
    let (document, duplicate) = api::json::value_and_duplicate_fields(raw)?;
    let duplicate = duplicate.map(|duplicate| ReadError::DuplicateField {
        object: duplicate.object,
        field: duplicate.field,
    });
    Ok((document, duplicate))
}

/// Parses `raw` into a JSON object, refusing a file that names a field
/// twice in one object at any level. JSON and root-shape errors win over
/// duplicates, so invalid JSON or a non-object root keeps its existing
/// refusal. The legacy preferences import (`sql::read_legacy`) reads this.
pub(in crate::local_state) fn object_without_duplicate_fields(
    raw: &str,
) -> Result<Map<String, Value>, ReadError> {
    let (document, duplicate) = value_and_duplicate_fields(raw)?;
    let Value::Object(document) = document else {
        return Err(ReadError::NotAnObject);
    };
    if let Some(duplicate) = duplicate {
        return Err(duplicate);
    }
    Ok(document)
}

/// Decode a SQLite runtime settings body. Raw values are strings, not JSON.
pub(in crate::local_state) fn decode_runtime_settings(
    key: &StoreKey,
    raw: &str,
    read_at: DurableTimestamp,
) -> Result<ReadDocument, ReadError> {
    let StoreKey::ScriptRuntimeSettings {
        profile,
        account,
        revision,
        content,
    } = key
    else {
        unreachable!("runtime settings key");
    };
    let (profile, account, revision, content) = (
        profile.as_str(),
        account.as_str(),
        *revision,
        content.as_str(),
    );
    let (value, duplicate) = value_and_duplicate_fields(raw)?;
    let Some(fields) = value.as_object() else {
        return Err(ReadError::NotScriptSettingsObject);
    };
    if let Some(duplicate) = duplicate {
        return Err(duplicate);
    }
    let unknown = fields
        .keys()
        .filter(|field| !SCRIPT_RUNTIME_SETTINGS_FIELDS.contains(&field.as_str()))
        .count()
        + unknown_row_fields(&value);
    let document: ScriptRuntimeSettingsDocument = serde_json::from_value(value)?;
    check_script_settings_scope(&document, profile, account, revision, content)?;
    let identity = script_runtime_settings_identity(profile, account, revision, content)?;
    let mut rows = Vec::with_capacity(document.rows.len());
    for (index, row) in document.rows.into_iter().enumerate() {
        let row = RuntimeSettingsRow::try_new(&identity, &row.namespace, &row.key, &row.raw)
            .map_err(|_| ReadError::ScriptSettingsRow { index })?;
        rows.push(row);
    }
    sort_script_rows(&mut rows)?;
    Ok(ReadDocument {
        snapshot: LeaseSnapshot::script_runtime_settings(rows),
        at: read_at,
        digest: digest(raw.as_bytes()),
        written_len: raw.len(),
        rewrite: if unknown == 0 {
            Rewrite::Lossless
        } else {
            Rewrite::Refused {
                unreadable: 0,
                lossy: unknown,
            }
        },
    })
}

fn check_script_settings_scope(
    document: &ScriptRuntimeSettingsDocument,
    profile: &str,
    account: &str,
    revision: i32,
    content: &str,
) -> Result<(), ReadError> {
    if document.schema_version != SCRIPT_RUNTIME_SETTINGS_SCHEMA_VERSION {
        return Err(ReadError::ScriptSettingsSchema {
            found: document.schema_version,
        });
    }
    if document.profile != profile || document.account != account {
        return Err(ReadError::Identity {
            profile: document.profile.clone(),
            account: document.account.clone(),
        });
    }
    if document.revision != revision || document.content != content {
        return Err(ReadError::ScriptSettingsScope);
    }
    if document.rows.len() > MAX_RUNTIME_SETTINGS_ROWS {
        return Err(ReadError::TooManyScriptSettings {
            rows: document.rows.len(),
        });
    }
    Ok(())
}

fn unknown_row_fields(value: &serde_json::Value) -> usize {
    let Some(rows) = value.get("rows").and_then(Value::as_array) else {
        return 0;
    };
    rows.iter().map(unknown_fields_of_row).sum()
}

fn unknown_fields_of_row(row: &Value) -> usize {
    let Some(fields) = row.as_object() else {
        return 0;
    };
    fields
        .keys()
        .filter(|field| !SCRIPT_RUNTIME_SETTING_ROW_FIELDS.contains(&field.as_str()))
        .count()
}

fn sort_script_rows(rows: &mut [RuntimeSettingsRow]) -> Result<(), ReadError> {
    rows.sort_by(compare_script_rows);
    if rows
        .windows(2)
        .any(|pair| pair[0].namespace() == pair[1].namespace() && pair[0].key() == pair[1].key())
    {
        return Err(ReadError::DuplicateScriptSetting);
    }
    Ok(())
}

fn compare_script_rows(
    left: &RuntimeSettingsRow,
    right: &RuntimeSettingsRow,
) -> std::cmp::Ordering {
    left.namespace()
        .cmp(right.namespace())
        .then(left.key().cmp(right.key()))
}

/// The bytes a script settings write publishes in canonical namespace/key order.
pub(in crate::local_state) fn script_runtime_settings_bytes(
    key: &StoreKey,
    rows: &[RuntimeSettingsRow],
) -> io::Result<Vec<u8>> {
    let StoreKey::ScriptRuntimeSettings {
        profile,
        account,
        revision,
        content,
    } = key
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "script settings write used a different store",
        ));
    };
    if rows.len() > MAX_RUNTIME_SETTINGS_ROWS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "script settings row limit exceeded",
        ));
    }
    let mut seen = HashSet::with_capacity(rows.len());
    let mut write_rows = Vec::with_capacity(rows.len());
    for row in rows {
        if !row_in_store(row, profile, account, *revision, content)
            || !seen.insert((row.namespace(), row.key()))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "script settings rows do not match their store",
            ));
        }
        write_rows.push(ScriptRuntimeSettingsWriteRow {
            namespace: row.namespace(),
            key: row.key(),
            raw: row.raw(),
        });
    }
    let document = ScriptRuntimeSettingsWriteDocument {
        schema_version: SCRIPT_RUNTIME_SETTINGS_SCHEMA_VERSION,
        profile,
        account,
        revision: *revision,
        content,
        rows: write_rows,
    };
    serde_json::to_vec_pretty(&document).map_err(io::Error::other)
}

fn row_in_store(
    row: &RuntimeSettingsRow,
    profile: &str,
    account: &str,
    revision: i32,
    content: &str,
) -> bool {
    let identity = row.identity();
    identity.domain() == LocalStateDomain::ScriptRuntimeSettings
        && identity.account().profile() == profile
        && identity.account().account() == account
        && identity.scope().revision().as_i32() == revision
        && identity.scope().content() == content
}
