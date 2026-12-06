use super::*;

pub(super) fn binding_record(binding: RunBinding) -> Value {
    json!({"slot_incarnation":binding.slot_incarnation,"run_key":binding.run_key,"dock_id":binding.dock_id})
}

pub(super) fn fault_record(fault: &ExtensionFault) -> Value {
    json!({"binding":binding_record(fault.binding),"sequence":fault.sequence,"entry":format!("{:?}",fault.entry),
        "code":format!("{:?}",fault.code),"detail":fault.detail.as_str()})
}

pub(super) fn end_record(end: &ExtensionEnd) -> Value {
    json!({"binding":binding_record(end.binding),"cause":format!("{:?}",end.cause),"vm_dropped":end.vm_dropped,
        "hook_failure":end.hook_failure.as_ref().map(|failure| json!({"code":failure.code.as_str(),"detail":failure.detail.as_str()})),
        "first_fault":end.first_fault.as_ref().map(fault_record),"load_error":end.load_error.as_ref().map(|error| error.as_str()),
        "disposed":{"staged":end.disposal_counts.staged,"queued":end.disposal_counts.queued,"completion":end.disposal_counts.completion,"handles":end.disposal_counts.handles}})
}

pub(super) fn named(value: ExtensionValue) -> Result<Map<String, Value>, String> {
    match value {
        ExtensionValue::List(mut values) if values.len() == 1 => {
            named(values.pop().expect("one value"))
        }
        ExtensionValue::List(values) if values.is_empty() => Ok(Map::new()),
        ExtensionValue::Named(fields) => fields
            .into_iter()
            .map(|(key, value)| Ok((key, json_value(value)?)))
            .collect(),
        _ => Err("expected one named table".into()),
    }
}

pub(super) fn json_value(value: ExtensionValue) -> Result<Value, String> {
    Ok(match value {
        ExtensionValue::Named(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(key, value)| Ok((key, json_value(value)?)))
                .collect::<Result<_, String>>()?,
        ),
        ExtensionValue::List(values) => Value::Array(
            values
                .into_iter()
                .map(json_value)
                .collect::<Result<_, _>>()?,
        ),
        ExtensionValue::String(value) => Value::String(value),
        ExtensionValue::Boolean(value) => Value::Bool(value),
        ExtensionValue::Integer(value) => Value::from(value),
        ExtensionValue::Number(value) => {
            Value::Number(serde_json::Number::from_f64(value).ok_or("nonfinite scenario argument")?)
        }
    })
}

pub(super) fn positional(
    value: ExtensionValue,
    lo: usize,
    hi: usize,
) -> Result<Vec<ExtensionValue>, String> {
    match value {
        ExtensionValue::List(values) if (lo..=hi).contains(&values.len()) => Ok(values),
        _ => Err(format!("expected {lo}–{hi} positional arguments")),
    }
}

pub(super) fn text(value: ExtensionValue) -> Result<String, String> {
    match value {
        ExtensionValue::String(text)
            if (1..=160).contains(&text.len()) && !text.chars().any(char::is_control) =>
        {
            Ok(text)
        }
        _ => Err("expected 1–160 printable bytes of text".into()),
    }
}

pub(super) fn take_optional_u64(
    args: &mut Map<String, Value>,
    field: &str,
    min: u64,
    max: u64,
) -> Result<Option<u64>, String> {
    let Some(value) = args.remove(field) else {
        return Ok(None);
    };
    value
        .as_u64()
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| format!("{field}: expected integer in {min}..={max}"))
        .map(Some)
}

pub(super) fn optional_text(
    args: &mut Map<String, Value>,
    field: &str,
) -> Result<Option<String>, String> {
    if args.contains_key(field) {
        grammar::take_string(args, field).map(Some)
    } else {
        Ok(None)
    }
}

pub(super) fn registry() -> &'static Arc<ExtensionRegistry> {
    static REGISTRY: std::sync::LazyLock<Arc<ExtensionRegistry>> = std::sync::LazyLock::new(|| {
        Arc::new(
            ExtensionRegistry::new(function_table(), Vec::new())
                .expect("valid static File scenario registry"),
        )
    });
    &REGISTRY
}

/// One static table: core calls, every registered check (including
/// `signal` and `silent`), the built-in seeds and `seed.ext`.
pub(super) fn function_table() -> Vec<ExtensionFunction> {
    use ExtensionMode::{Await, Finish, Request};
    {
        let mut functions = vec![
            ExtensionFunction {
                name: "step",
                mode: Request,
            },
            ExtensionFunction {
                name: "phase",
                mode: Request,
            },
            ExtensionFunction {
                name: "mark",
                mode: Request,
            },
            ExtensionFunction {
                name: "note",
                mode: Request,
            },
            ExtensionFunction {
                name: "seal",
                mode: Request,
            },
            ExtensionFunction {
                name: "finish",
                mode: Finish,
            },
            ExtensionFunction {
                name: "shot",
                mode: Await,
            },
            ExtensionFunction {
                name: "expect.server_var",
                mode: Await,
            },
            ExtensionFunction {
                name: "relog",
                mode: Await,
            },
            ExtensionFunction {
                name: "signal",
                mode: Request,
            },
        ];
        for &(check, watch, probe) in grammar::FILE_CHECK_ENTRIES {
            functions.extend([
                ExtensionFunction {
                    name: check,
                    mode: Await,
                },
                ExtensionFunction {
                    name: watch,
                    mode: Request,
                },
                ExtensionFunction {
                    name: probe,
                    mode: Await,
                },
            ]);
        }
        functions.extend(
            super::super::fixtures::SEED_ENTRIES
                .iter()
                .map(|&(name, _)| ExtensionFunction::new(name, Await)),
        );
        // Path scenarios only: admission refuses it without a loaded pack.
        functions.push(ExtensionFunction::new("seed.ext", Await));
        functions
    }
}
