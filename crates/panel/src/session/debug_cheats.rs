//! Debug-panel destination and max-me cheat tables.

use super::*;

/// One Teles-popup dest: button label, `CLIENT_CHEAT` body, hover text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DebugDest {
    pub label: &'static str,
    pub cheat: &'static str,
    pub tooltip: &'static str,
}

/// Debug heading buttons. TutSkip is omitted once the profile is known
/// skipped or still unknown (a `getvar` is in flight).
pub fn debug_main_buttons_for(class: ProfileClass, show_tutskip: bool) -> Vec<&'static str> {
    if class != ProfileClass::Local {
        return vec!["DebugPanel"];
    }
    let mut labels = vec!["DebugPanel"];
    if show_tutskip {
        labels.push("TutSkip");
    }
    labels.extend(["Lumbridge", "maxme", "Teles"]);
    labels
}

/// Named dest cheats for the Teles popup (`[debugproc]` names).
pub fn debug_dest_cheats() -> &'static [DebugDest] {
    // Engine debugprocs are `::<debugProcChar><name>` with debugProcChar
    // default `~` (`::~home`). Engine commands (`tele`, `setvar`,
    // `setstat`) have no tilde.
    &[
        DebugDest {
            label: "Lumbridge",
            cheat: "~home",
            tooltip: "Lumbridge courtyard",
        },
        DebugDest {
            label: "Varrock",
            cheat: "~varrock",
            tooltip: "Varrock square",
        },
        DebugDest {
            label: "Falador",
            cheat: "~falador",
            tooltip: "Falador square",
        },
        DebugDest {
            label: "Draynor",
            cheat: "~draynor",
            tooltip: "Draynor Village",
        },
        DebugDest {
            label: "PortSarim",
            cheat: "~portsarim",
            tooltip: "Port Sarim docks",
        },
        DebugDest {
            label: "Rimmington",
            cheat: "~rimmington",
            tooltip: "Rimmington",
        },
        DebugDest {
            label: "AlKharid",
            cheat: "~alkharid",
            tooltip: "Al Kharid",
        },
        DebugDest {
            label: "Seers",
            cheat: "~seers",
            tooltip: "Seers' Village",
        },
        DebugDest {
            label: "Giants",
            cheat: "~giants",
            tooltip: "Hill Giants (Edgeville dungeon)",
        },
        DebugDest {
            label: "Entrana",
            cheat: "~entrana",
            tooltip: "Entrana (no weapons/armour)",
        },
        DebugDest {
            label: "Brimhaven",
            cheat: "~brimhaven",
            tooltip: "Brimhaven",
        },
        DebugDest {
            label: "Ardy",
            cheat: "~ardy",
            tooltip: "East Ardougne",
        },
        DebugDest {
            label: "Kbd",
            cheat: "~kbd",
            tooltip: "King Black Dragon lair",
        },
        DebugDest {
            label: "Elvarg",
            cheat: "~elvarg",
            tooltip: "Elvarg on Crandor",
        },
        DebugDest {
            label: "Greenland",
            cheat: "~greenland",
            tooltip: "Fields north of Tree Gnome Stronghold (not green dragons)",
        },
        DebugDest {
            label: "Gb",
            cheat: "~gb",
            tooltip: "Gnome Ball pitch",
        },
        DebugDest {
            label: "Ma",
            cheat: "~ma",
            tooltip: "Mage Arena (Wilderness)",
        },
        DebugDest {
            label: "Pvp",
            cheat: "~pvp",
            tooltip: "PvP / bounty area",
        },
        DebugDest {
            label: "Duel",
            cheat: "~duel",
            tooltip: "Duel Arena",
        },
        DebugDest {
            label: "Trawler",
            cheat: "~trawler",
            tooltip: "Fishing Trawler",
        },
        DebugDest {
            label: "Gamesroom",
            cheat: "~gamesroom",
            tooltip: "Burthorpe Games Room",
        },
        DebugDest {
            label: "Mortton",
            cheat: "~mortton",
            tooltip: "Mort'ton",
        },
    ]
}

/// `setstat <skill> 99` for the skills `[debugproc,maxme]` advances.
pub fn debug_maxme_cheats() -> &'static [&'static str] {
    api::interact::MAXME_SETSTATS
}
