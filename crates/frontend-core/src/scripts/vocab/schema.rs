//! A card's settings schema, borrowed or owned: the fields the parameter
//! editors walk and the rows they summarise.

use super::setting::SettingView;

/// A card's settings schema, borrowed.
#[derive(Debug, Clone, Copy)]
pub struct SchemaRef<'a>(&'a [script::SettingDef]);

impl<'a> SchemaRef<'a> {
    pub(crate) fn new(fields: &'a [script::SettingDef]) -> Self {
        Self(fields)
    }

    /// A view over script setting definitions (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_script(fields: &'a [script::SettingDef]) -> Self {
        Self(fields)
    }

    pub(crate) fn defs(&self) -> &'a [script::SettingDef] {
        self.0
    }

    /// No fields.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The number of fields.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// The fields in schema order.
    pub fn iter(&self) -> impl Iterator<Item = SettingView<'a>> + 'a {
        self.0.iter().map(SettingView::new)
    }

    /// The field with id `id`.
    pub fn get(&self, id: &str) -> Option<SettingView<'a>> {
        self.0.iter().find(|def| def.id == id).map(SettingView::new)
    }

    /// The field at `index`.
    pub fn field(&self, index: usize) -> Option<SettingView<'a>> {
        self.0.get(index).map(SettingView::new)
    }

    /// The `(label, value)` rows of `bag` over this schema (the parameter
    /// summary a strip shows).
    pub fn parameter_rows(
        &self,
        bag: &serde_json::Map<String, serde_json::Value>,
    ) -> Vec<(String, String)> {
        script::parameter_rows(self.0, bag)
    }
}

/// An owned copy of a settings schema, for a front end that keeps the
/// schema it draws across frames (its buffer is reused on refresh).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct OwnedSchema(Vec<script::SettingDef>);

impl OwnedSchema {
    /// The schema, borrowed.
    pub fn as_ref(&self) -> SchemaRef<'_> {
        SchemaRef::new(&self.0)
    }

    /// Replace the copy with `schema`, reusing the buffer. Copies nothing
    /// when the copy already equals `schema`, so a per-frame call over an
    /// unchanged schema does not allocate.
    pub fn copy_from(&mut self, schema: SchemaRef<'_>) {
        if self.0.as_slice() != schema.defs() {
            super::super::util::refill(&mut self.0, schema.defs());
        }
    }

    /// Drop every field.
    pub fn clear(&mut self) {
        self.0.clear();
    }
}
