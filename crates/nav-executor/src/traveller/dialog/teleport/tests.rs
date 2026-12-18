use super::*;

#[test]
fn spell_fallback_requires_the_exact_landing_plane() {
    if !api::test_support::game_data_available() {
        return;
    }
    let snapshot = GameSnapshot::new();
    for revision in [api::ClientRevision::R274, api::ClientRevision::R289] {
        let tower = WorldTile::new(2933, 4713, 2);
        assert_eq!(spell_button(&snapshot, tower, revision), Some(1541));
        assert_eq!(
            spell_button(&snapshot, WorldTile { level: 0, ..tower }, revision),
            None
        );
    }
}
