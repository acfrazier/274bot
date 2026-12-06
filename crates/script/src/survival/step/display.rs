//! Display text for the survival need and the survival report.

use std::fmt;

use super::{Decision, SurvivalReport};
use crate::survival::cure::CureWhy;
use crate::survival::math::SurvivalNeed;

impl fmt::Display for SurvivalNeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SurvivalNeed::Cure { or_food, .. } if *or_food > 0 => {
                write!(f, "poisoned: would die; needs antipoison or {or_food} food")
            }
            SurvivalNeed::Cure { .. } => f.write_str("poisoned: would die; needs antipoison"),
            SurvivalNeed::Food { count, .. } => write!(f, "would die: needs {count} food"),
        }
    }
}

impl fmt::Display for SurvivalReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(decision_text(self.decision))?;
        if let Some(need) = self.need {
            write!(f, ": {need}")?;
        } else if let Some(why) = self.why {
            f.write_str(why_text(why))?;
        }
        Ok(())
    }
}

fn decision_text(decision: Decision) -> &'static str {
    match decision {
        Decision::None => "None",
        Decision::Drinking => "Drinking",
        Decision::Eating => "Eating",
        Decision::Needed => "Needed",
        Decision::Parked => "Parked",
    }
}

fn why_text(why: CureWhy) -> &'static str {
    match why {
        CureWhy::Emergency => ": emergency",
        CureWhy::Lethal => ": lethal",
        CureWhy::BelowLine => ": below eating line",
        CureWhy::RouteRefused => ": route refused",
        CureWhy::Always => ": always",
    }
}
