use super::*;

#[derive(Default)]
pub struct Search {
    key: Option<Digest>,
    query: String,
    results: Vec<usize>,
}
impl Search {
    /// Called on edit/publication, not each paint; unchanged input does no work.
    pub fn update(&mut self, catalogue: &Catalogue, query: &str) -> Result<bool, MapError> {
        if query.len() > Text::MAX_BYTES {
            return Err(MapError::Limit("search text"));
        }
        if self.key == Some(catalogue.key) && self.query == query {
            return Ok(false);
        }
        self.query.clear();
        self.query.push_str(query);
        self.key = Some(catalogue.key);
        let needle = normalize(query);
        self.results.clear();
        self.results.extend(
            catalogue
                .entries
                .iter()
                .enumerate()
                .filter_map(|(i, e)| e.search.contains(&needle).then_some(i)),
        );
        Ok(true)
    }
    pub fn results(&self) -> &[usize] {
        &self.results
    }
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

pub(super) fn normalize(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    normalize_into(&mut result, s);
    result
}
pub(super) fn normalize_into(result: &mut String, s: &str) {
    for word in s.split('/').flat_map(str::split_whitespace) {
        if !result.is_empty() {
            result.push(' ');
        }
        result.extend(word.chars().flat_map(char::to_lowercase));
    }
}
