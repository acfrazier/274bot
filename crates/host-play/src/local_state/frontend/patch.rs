//! The preference patch: its member plan, the owned-value checks and the
//! preference path writer.

use super::*;

#[derive(Debug)]
pub(in crate::local_state) struct PatchMember {
    pub(in crate::local_state) path: Vec<String>,
    pub(in crate::local_state) value: Option<Value>,
}

/// One bounded set of changed JSON-member intents.
#[derive(Debug, Default)]
pub struct PreferencePatch {
    pub(in crate::local_state) members: Vec<PatchMember>,
    pub(in crate::local_state) encoded_bytes: usize,
}

pub(in crate::local_state) struct PlannedMember<'a> {
    path: Vec<String>,
    value: Option<&'a Value>,
}

#[derive(Default)]
pub(in crate::local_state) struct PatchPlan<'a> {
    members: Vec<PlannedMember<'a>>,
    encoded_bytes: usize,
}
pub(in crate::local_state) struct JsonByteCounter(usize);

impl io::Write for JsonByteCounter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_add(bytes.len())
            .ok_or_else(|| io::Error::other("serialized preference value is too large"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(in crate::local_state) fn encoded_json_len(value: &Value) -> Result<usize, serde_json::Error> {
    let mut counter = JsonByteCounter(0);
    serde_json::to_writer(&mut counter, value)?;
    Ok(counter.0)
}

impl PreferencePatch {
    /// Create an empty patch.
    pub fn new() -> Self {
        Self::default()
    }

    /// The recursive member intent that changes `before` into `after`.
    pub fn between(
        before: &Map<String, Value>,
        after: &Map<String, Value>,
    ) -> Result<Self, PreferenceError> {
        let mut plan = PatchPlan::default();
        collect_patch_diff(before, after, &mut Vec::new(), &mut plan)?;
        Ok(Self::from_plan(plan))
    }

    /// Set one top-level member.
    pub fn set(key: &str, value: Value) -> Result<Self, PreferenceError> {
        Self::member(&[key], Some(value))
    }

    /// Create a patch with one member set or removed.
    pub fn member(path: &[&str], value: Option<Value>) -> Result<Self, PreferenceError> {
        let mut patch = Self::new();
        patch.set_member(path, value)?;
        Ok(patch)
    }

    /// Add one set or removal intent at a nested JSON-member path.
    pub fn set_member(
        &mut self,
        path: &[&str],
        value: Option<Value>,
    ) -> Result<(), PreferenceError> {
        let mut addition = Self::new();
        match value {
            Some(value) => plan_owned_value(path, value, &mut addition)?,
            None => add_owned_member(path, None, path_bytes(path)?, &mut addition)?,
        }
        self.append_patch(addition)
    }

    /// Whether this patch has no changed-member intent.
    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    pub(in crate::local_state) fn from_plan(plan: PatchPlan<'_>) -> Self {
        let members = plan
            .members
            .into_iter()
            .map(|member| PatchMember {
                path: member.path,
                value: member.value.cloned(),
            })
            .collect();
        Self {
            members,
            encoded_bytes: plan.encoded_bytes,
        }
    }

    pub(in crate::local_state) fn append_patch(
        &mut self,
        mut addition: Self,
    ) -> Result<(), PreferenceError> {
        let count = self.members.len().saturating_add(addition.members.len());
        let bytes = self.encoded_bytes.saturating_add(addition.encoded_bytes);
        if count > MAX_PREF_EDIT_CHANGES || bytes > MAX_PREF_EDIT_BYTES {
            return Err(PreferenceError::validation(
                "<document>",
                ValidationReason::TooLong,
                "the preference patch exceeds its change or byte limit",
            ));
        }
        if self.members.is_empty() {
            *self = addition;
        } else {
            self.members.append(&mut addition.members);
            self.encoded_bytes = bytes;
        }
        Ok(())
    }
}

pub(in crate::local_state) fn plan_owned_value(
    path: &[&str],
    value: Value,
    patch: &mut PreferencePatch,
) -> Result<(), PreferenceError> {
    let key_bytes = path_bytes(path)?;
    let encoded_len = encoded_json_len(&value).map_err(|error| {
        PreferenceError::caused(
            join_path(path),
            format!("cannot encode JSON value: {error}"),
        )
    })?;
    if encoded_len <= MAX_PREF_VALUE_BYTES {
        return add_owned_member(path, Some(value), key_bytes + encoded_len, patch);
    }
    let Value::Object(members) = value else {
        return Err(PreferenceError::validation(
            join_path(path),
            ValidationReason::TooLong,
            "a preference value exceeds the per-member byte limit",
        ));
    };
    add_owned_member(path, None, key_bytes, patch)?;
    for (member, value) in members {
        let mut nested = path.to_vec();
        nested.push(&member);
        plan_owned_value(&nested, value, patch)?;
    }
    Ok(())
}

pub(in crate::local_state) fn add_owned_member(
    path: &[&str],
    value: Option<Value>,
    encoded_bytes: usize,
    patch: &mut PreferencePatch,
) -> Result<(), PreferenceError> {
    let next_bytes = patch.encoded_bytes.saturating_add(encoded_bytes);
    if patch.members.len() >= MAX_PREF_EDIT_CHANGES || next_bytes > MAX_PREF_EDIT_BYTES {
        return Err(PreferenceError::validation(
            join_path(path),
            ValidationReason::TooLong,
            "the preference patch exceeds its change or byte limit",
        ));
    }
    patch.members.push(PatchMember {
        path: path.iter().map(|member| (*member).to_string()).collect(),
        value,
    });
    patch.encoded_bytes = next_bytes;
    Ok(())
}

pub(in crate::local_state) fn collect_patch_diff<'a>(
    before: &'a Map<String, Value>,
    after: &'a Map<String, Value>,
    path: &mut Vec<String>,
    plan: &mut PatchPlan<'a>,
) -> Result<(), PreferenceError> {
    for key in before.keys().filter(|key| !after.contains_key(*key)) {
        path.push(key.clone());
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        plan_add(&refs, None, path_bytes(&refs)?, plan)?;
        path.pop();
    }
    for (key, new) in after {
        let old = before.get(key);
        if old == Some(new) {
            continue;
        }
        path.push(key.clone());
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        match (old.and_then(Value::as_object), new.as_object()) {
            (Some(old), Some(new)) => collect_patch_diff(old, new, path, plan)?,
            _ => plan_value(&refs, new, plan)?,
        }
        path.pop();
    }
    Ok(())
}

pub(in crate::local_state) fn plan_value<'a>(
    path: &[&str],
    value: &'a Value,
    plan: &mut PatchPlan<'a>,
) -> Result<(), PreferenceError> {
    let key_bytes = path_bytes(path)?;
    let encoded_len = encoded_json_len(value).map_err(|error| {
        PreferenceError::caused(
            join_path(path),
            format!("cannot encode JSON value: {error}"),
        )
    })?;
    if encoded_len <= MAX_PREF_VALUE_BYTES {
        return plan_add(path, Some(value), key_bytes + encoded_len, plan);
    }
    let Some(members) = value.as_object() else {
        return Err(PreferenceError::validation(
            join_path(path),
            ValidationReason::TooLong,
            "a preference value exceeds the per-member byte limit",
        ));
    };
    plan_add(path, None, key_bytes, plan)?;
    for (member, value) in members {
        let mut nested = path.to_vec();
        nested.push(member);
        plan_value(&nested, value, plan)?;
    }
    Ok(())
}

pub(in crate::local_state) fn plan_add<'a>(
    path: &[&str],
    value: Option<&'a Value>,
    encoded_bytes: usize,
    plan: &mut PatchPlan<'a>,
) -> Result<(), PreferenceError> {
    let key_bytes = path_bytes(path)?;
    let encoded_bytes = encoded_bytes.max(key_bytes);
    let next_bytes = plan.encoded_bytes.saturating_add(encoded_bytes);
    if plan.members.len() >= MAX_PREF_EDIT_CHANGES || next_bytes > MAX_PREF_EDIT_BYTES {
        return Err(PreferenceError::validation(
            join_path(path),
            ValidationReason::TooLong,
            "the preference patch exceeds its change or byte limit",
        ));
    }
    plan.members.push(PlannedMember {
        path: path.iter().map(|member| (*member).to_string()).collect(),
        value,
    });
    plan.encoded_bytes = next_bytes;
    Ok(())
}

pub(in crate::local_state) fn path_bytes(path: &[&str]) -> Result<usize, PreferenceError> {
    if path.is_empty() {
        return Err(PreferenceError::validation(
            "<document>",
            ValidationReason::Empty,
            "a preference path must contain at least one member",
        ));
    }
    let bytes = path.iter().map(|member| member.len()).sum::<usize>() + path.len() - 1;
    if bytes > MAX_PREF_KEY_CHARS {
        return Err(PreferenceError::validation(
            join_path(path),
            ValidationReason::TooLong,
            "a preference path exceeds the key byte limit",
        ));
    }
    if path.iter().any(|member| !valid_member(member)) {
        return Err(PreferenceError::validation(
            join_path(path),
            ValidationReason::BadChars,
            "preference path members must use letters, digits, '.', '_' or '-'",
        ));
    }
    Ok(bytes)
}

fn valid_member(member: &str) -> bool {
    !member.is_empty()
        && member
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

pub(in crate::local_state) fn join_path(path: &[&str]) -> String {
    let mut joined = String::new();
    write_preference_path(path, &mut joined);
    joined
}

pub(in crate::local_state) fn write_preference_path(path: &[&str], output: &mut String) {
    for (index, member) in path.iter().enumerate() {
        if index > 0 {
            output.push('.');
        }
        for character in member.chars() {
            push_escaped(output, character);
        }
    }
}

fn push_escaped(output: &mut String, character: char) {
    if matches!(character, '.' | '\\' | ';' | ':') {
        output.push('\\');
        output.push(character);
    } else if character.is_control() {
        output.extend(character.escape_default());
    } else if matches!(character, '\u{2028}' | '\u{2029}') {
        output.extend(character.escape_unicode());
    } else {
        output.push(character);
    }
}
