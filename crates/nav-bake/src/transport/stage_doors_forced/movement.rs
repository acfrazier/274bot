//! Movement primitives the interpreter models, proven from reviewed content
//! proc bodies before any forced edge is emitted.
use super::*;

fn playerwalk_body() -> &'static [Stmt] {
    static PLAYERWALK_BODY: std::sync::LazyLock<Vec<Stmt>> =
        std::sync::LazyLock::new(parse_reviewed_playerwalk);
    PLAYERWALK_BODY.as_slice()
}
fn parse_reviewed_playerwalk() -> Vec<Stmt> {
    let (_, _, _, body) = header_blocks(include_str!("../engine_obstacle_procs.rs2"))
        .into_iter()
        .find(|(kind, name, _, _)| kind == "proc" && name == "playerwalk")
        .expect("reviewed playerwalk procedure");
    parse_body(&body).expect("reviewed playerwalk syntax")
}

fn primitive_defined(src: &Sources, name: &str) -> bool {
    matches!(src.procs.get(name).map(Vec::as_slice), Some([_]))
}

/// Movement primitives the interpreter models by name. A primitive is used
/// when the content defines it, and the helpers it relies on, exactly once.
/// The gate's `playerwalk` also matches its reviewed body, which proves its
/// destination and distance-based wait.
pub(super) fn movement_proofs(src: &Sources) -> HashSet<String> {
    let mut proofs = HashSet::new();
    if primitive_defined(src, "forcemove") && primitive_defined(src, "agility_walk") {
        proofs.insert("forcemove".to_owned());
    }
    if primitive_defined(src, "agility_force_move") && primitive_defined(src, "agility_walk") {
        proofs.insert("agility_force_move".to_owned());
    }
    if primitive_defined(src, "agility_exactmove") {
        proofs.insert("agility_exactmove".to_owned());
    }
    if primitive_defined(src, "agility_climb_up") {
        proofs.insert("agility_climb_up".to_owned());
    }
    if playerwalk_proven(src) {
        proofs.insert("playerwalk".to_owned());
    }
    if obstacle_appearance_primitives(src) {
        proofs.insert("obstacle_appearance".to_owned());
    }
    proofs
}

fn playerwalk_proven(src: &Sources) -> bool {
    proc_block(src, "playerwalk").is_some_and(|block| {
        matches!(block.params.as_slice(), [param] if param == "$coord")
            && block.body.as_slice() == playerwalk_body()
    })
}

const OBSTACLE_APPEARANCE_PRIMITIVES: [&str; 7] = [
    "set_forcemove_bas",
    "set_walkbas",
    "set_readywalk_bas",
    "set_readywalkturn_bas",
    "bas_set",
    "update_bas",
    "inzone_coord_pair_table",
];

fn obstacle_appearance_primitives(src: &Sources) -> bool {
    OBSTACLE_APPEARANCE_PRIMITIVES
        .iter()
        .all(|primitive| primitive_defined(src, primitive))
}

pub fn proc_block<'a>(src: &'a Sources, name: &str) -> Option<&'a Block> {
    match src.procs.get(name)?.as_slice() {
        [proc] => proc.block.as_ref(),
        _ => None,
    }
}
