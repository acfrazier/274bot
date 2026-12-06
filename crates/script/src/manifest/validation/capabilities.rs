//! The shared capability declaration: which named host capabilities a manifest may claim.

use super::*;

/// Decodes a capability list using the shared capability names and policy.
///
/// `field_path` is supplied by the frontend because compat declarations use a
/// different field name from the native manifest.
pub fn validate_capabilities(
    literal: &SpannedLiteral,
    field_path: &str,
    capabilities_allowed: bool,
) -> Result<DeclaredHostCapabilities, ManifestValidationError> {
    let Some(items) = literal.array() else {
        return Err(validation_error(
            &literal.span,
            field_path,
            ManifestValidationReason::WrongType("array of strings"),
        ));
    };
    if !capabilities_allowed {
        return match items.first() {
            None => Ok(DeclaredHostCapabilities::EMPTY),
            Some(item) => Err(unsupported_capability(item, field_path)),
        };
    }
    declared_capabilities(items, field_path)
}

/// The error for the first capability of a frontend that supports none of them.
fn unsupported_capability(item: &SpannedLiteral, field_path: &str) -> ManifestValidationError {
    let Some(name) = item.string() else {
        return validation_error(
            &item.span,
            field_path,
            ManifestValidationReason::WrongType("string"),
        );
    };
    let reason = match name {
        "host-packet-protocol" => ManifestValidationReason::UnsupportedCapability(name.to_owned()),
        _ => ManifestValidationReason::UnknownCapability(name.to_owned()),
    };
    validation_error(&item.span, field_path, reason)
}

/// The capabilities a supporting frontend declares: each name once, each known.
fn declared_capabilities(
    items: &[SpannedLiteral],
    field_path: &str,
) -> Result<DeclaredHostCapabilities, ManifestValidationError> {
    let mut seen = HashSet::with_capacity(items.len());
    let mut capabilities = DeclaredHostCapabilities::EMPTY;
    for item in items {
        let Some(name) = item.string() else {
            return Err(validation_error(
                &item.span,
                field_path,
                ManifestValidationReason::WrongType("string"),
            ));
        };
        if !seen.insert(name) {
            return Err(validation_error(
                &item.span,
                field_path,
                ManifestValidationReason::DuplicateCapability(name.to_owned()),
            ));
        }
        match name {
            "host-packet-protocol" => {
                capabilities = [HostCapability::HostPacketProtocol].into_iter().collect();
            }
            _ => {
                return Err(validation_error(
                    &item.span,
                    field_path,
                    ManifestValidationReason::UnknownCapability(name.to_owned()),
                ));
            }
        }
    }
    Ok(capabilities)
}
