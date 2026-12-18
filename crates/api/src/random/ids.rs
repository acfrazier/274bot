use super::FightEvent;

/// Random-event content and interface layout shared by detection, solvers and live oracles.
#[derive(Debug, PartialEq, Eq)]
pub struct RandomEventIds {
    pub lamp_obj: i32,
    pub lamp_if_root: i32,
    pub lamp_if_first: i32,
    pub lamp_if_confirm: i32,
    /// `xplamp.if` option order, not the full client skill list.
    pub lamp_if_skills: [&'static str; 19],
    pub mime_square: (i32, i32),
    pub mime_if_root: i32,
    pub mime_if_buttons: [i32; 8],
    /// `macro_event_mime` animation sequence to answer index.
    pub mime_emote_by_seq: [(i32, usize); 8],
    pub strange_box_obj: i32,
    pub cube_if_root: i32,
    pub cube_if_models: [i32; 3],
    pub cube_if_question: i32,
    pub cube_if_buttons: [i32; 3],
    /// `macro_cube` model object, shape and colour.
    pub cube_parts: [(i32, &'static str, &'static str); 15],
    pub maze_square: (i32, i32),
    pub maze_shrine: (i32, i32),
    pub maze_shrine_size: i32,
    pub maze_shrine_door: (i32, i32),
    pub maze_wall_id: i32,
    pub maze_door_ids: [i32; 5],
    /// In door ID order: unrestricted, on-axis or off-axis (0, 1 or 2).
    pub maze_door_directions: [i32; 5],
    pub maze_shrine_loc: i32,
    pub maze_touch_stands: [(i32, i32); 3],
    pub whirlpool_npc_ids: [usize; 4],
    pub angry_plant_npc: usize,
    pub swarm_npc: usize,
    pub(super) fight_npcs: [(usize, usize, FightEvent); 6],
}

impl RandomEventIds {
    /// Shared layout for callers without a revision, including const contexts.
    pub const DEFAULT: &'static Self = Self::REV_274_289;

    /// Revision 377 retains the same random-event layout as 274 and 289.
    pub const fn for_revision(rev: u16) -> Option<&'static Self> {
        match rev {
            274 | 289 | 377 => Some(Self::DEFAULT),
            _ => None,
        }
    }

    const SHRINE: (i32, i32) = (2911, 4575);
    const SHRINE_DOOR: (i32, i32) = (2910, 4576);

    /// Lost City `obj.pack`, `loc.pack`, `npc.pack` and random-event interfaces.
    pub const REV_274_289: &'static Self = &Self {
        lamp_obj: 2528,
        lamp_if_root: 2808,
        lamp_if_first: 2812,
        lamp_if_confirm: 2831,
        lamp_if_skills: [
            "attack",
            "strength",
            "ranged",
            "magic",
            "defence",
            "hitpoints",
            "prayer",
            "agility",
            "herblore",
            "thieving",
            "crafting",
            "runecraft",
            "mining",
            "smithing",
            "fishing",
            "cooking",
            "firemaking",
            "woodcutting",
            "fletching",
        ],
        mime_square: (31, 74),
        mime_if_root: 6543,
        mime_if_buttons: [6546, 6547, 6548, 6549, 6550, 6551, 6552, 6553],
        mime_emote_by_seq: [
            (860, 0),
            (857, 1),
            (861, 2),
            (866, 3),
            (1130, 4),
            (1129, 5),
            (1128, 6),
            (1131, 7),
        ],
        strange_box_obj: 3062,
        cube_if_root: 6554,
        cube_if_models: [6555, 6557, 6559],
        cube_if_question: 6561,
        cube_if_buttons: [6562, 6563, 6564],
        cube_parts: [
            (3063, "triangle", "red"),
            (3065, "triangle", "blue"),
            (3067, "triangle", "yellow"),
            (3069, "square", "red"),
            (3071, "square", "blue"),
            (3073, "square", "yellow"),
            (3075, "circle", "red"),
            (3077, "circle", "blue"),
            (3079, "circle", "yellow"),
            (3081, "star", "red"),
            (3083, "star", "blue"),
            (3085, "star", "yellow"),
            (3087, "half moon", "red"),
            (3089, "half moon", "blue"),
            (3091, "half moon", "yellow"),
        ],
        maze_square: (45, 71),
        maze_shrine: Self::SHRINE,
        maze_shrine_size: 3,
        maze_shrine_door: Self::SHRINE_DOOR,
        maze_wall_id: 3626,
        maze_door_ids: [3628, 3629, 3630, 3631, 3632],
        maze_door_directions: [0, 1, 2, 2, 1],
        maze_shrine_loc: 3634,
        maze_touch_stands: [
            Self::SHRINE_DOOR,
            (Self::SHRINE.0, Self::SHRINE.1 + 1),
            (Self::SHRINE.0 - 1, Self::SHRINE.1 + 2),
        ],
        whirlpool_npc_ids: [403, 404, 405, 406],
        angry_plant_npc: 408,
        swarm_npc: 411,
        fight_npcs: [
            (391, 396, FightEvent::RiverTroll),
            (413, 418, FightEvent::RockGolem),
            (419, 424, FightEvent::Zombie),
            (425, 430, FightEvent::Shade),
            (431, 436, FightEvent::Watchman),
            (438, 443, FightEvent::TreeSpirit),
        ],
    };
}
