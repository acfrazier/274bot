use super::*;

struct Row {
    slot: i32,
    id: i32,
    name: &'static str,
}

impl BankSortRow for Row {
    fn slot(&self) -> i32 {
        self.slot
    }
    fn id(&self) -> i32 {
        self.id
    }
    fn name(&self) -> Option<&str> {
        Some(self.name)
    }
    fn cost(&self) -> i32 {
        1
    }
}

fn rows(layout: &[(i32, &'static str)]) -> Vec<Row> {
    layout
        .iter()
        .enumerate()
        .map(|(slot, (id, name))| Row {
            slot: slot as i32,
            id: *id,
            name,
        })
        .collect()
}

const SEED_ORDER: [(i32, &str); 5] = [
    (440, "Iron ore"),
    (199, "Grimy guam leaf"),
    (379, "Lobster"),
    (556, "Air rune"),
    (995, "Coins"),
];

#[test]
fn reverse_category_seed_is_unsorted() {
    let seed = rows(&SEED_ORDER);
    assert_eq!(sort_state(&seed), Some(SortState::Unsorted));
    assert!(holds_seeded_categories(&seed));
}

#[test]
fn category_order_is_sorted() {
    let mut layout = SEED_ORDER;
    layout.reverse();
    let sorted = rows(&layout);
    assert_eq!(sort_state(&sorted), Some(SortState::Sorted));
    assert!(holds_seeded_categories(&sorted));
}

#[test]
fn sparse_slots_and_missing_categories_are_not_judged() {
    let mut layout = SEED_ORDER;
    layout.reverse();
    let mut sparse = rows(&layout);
    sparse[2].slot = 9;
    assert_eq!(sort_state(&sparse), None);
    assert!(!holds_seeded_categories(&rows(&layout[..4])));
}
