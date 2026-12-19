//! Skill table, 1:1 with `webclient/src/client/Skill.ts`.

pub struct Skill;

#[expect(
    non_upper_case_globals,
    reason = "1:1 with TS `Skill.count`/`Skill.names`/`Skill.used`; the renderer, scenario observer and the api crate's mirror use these names"
)]
impl Skill {
    pub const count: usize = 25;
    pub const names: [&str; 25] = [
        "attack",
        "defence",
        "strength",
        "hitpoints",
        "ranged",
        "prayer",
        "magic",
        "cooking",
        "woodcutting",
        "fletching",
        "fishing",
        "firemaking",
        "crafting",
        "smithing",
        "mining",
        "herblore",
        "agility",
        "thieving",
        "slayer",
        "-unused-",
        "runecraft",
        "-unused-",
        "-unused-",
        "-unused-",
        "-unused-",
    ];
    pub const used: [bool; 25] = [
        true, true, true, true, true, true, true, true, true, true, true, true, true, true, true,
        true, true, true, false, false, true, false, false, false, false,
    ];
}
