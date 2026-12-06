//! Borrowed requirement-name lists shared by owned and compact rows.

/// A borrowed list of requirement names. Compact graphs store boxed strings;
/// owned edges keep their historical `String` vector.
#[derive(Clone, Copy)]
pub enum NameList<'a> {
    Strings(&'a [String]),
    Boxes(&'a [Box<str>]),
}

impl std::fmt::Debug for NameList<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries((*self).iter()).finish()
    }
}

impl<'a> NameList<'a> {
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    pub fn len(self) -> usize {
        match self {
            Self::Strings(values) => values.len(),
            Self::Boxes(values) => values.len(),
        }
    }

    pub fn iter(self) -> impl Iterator<Item = &'a str> {
        let mut index = 0;
        std::iter::from_fn(move || {
            let value = match self {
                Self::Strings(values) => values.get(index)?.as_str(),
                Self::Boxes(values) => values.get(index)?.as_ref(),
            };
            index += 1;
            Some(value)
        })
    }

    pub fn contains(self, needle: &str) -> bool {
        self.iter().any(|value| value == needle)
    }
}
