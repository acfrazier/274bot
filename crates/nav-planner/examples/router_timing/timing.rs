//! Nearest-rank p95 of eleven samples is the batch maximum. Taking the
//! median of three batch p95 values drops one isolated slow batch.

use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Summary {
    pub median_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

#[derive(Clone, Copy)]
pub struct Band {
    pub baseline_max_ms: f64,
    pub baseline_spread_ms: f64,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Pass,
    Marginal,
    Fail,
}

impl Band {
    pub const fn strict(max_p95_ms: f64) -> Self {
        Self {
            baseline_max_ms: max_p95_ms,
            baseline_spread_ms: 0.0,
        }
    }

    pub fn verdict(self, p95_ms: f64) -> Verdict {
        if !p95_ms.is_finite() {
            Verdict::Fail
        } else if p95_ms <= self.baseline_max_ms {
            Verdict::Pass
        } else if p95_ms < self.baseline_max_ms + self.baseline_spread_ms {
            Verdict::Marginal
        } else {
            Verdict::Fail
        }
    }
}

pub fn parse_ceiling(value: &str) -> Result<f64, String> {
    let ceiling: f64 = value.parse().map_err(|_| "invalid --max-p95-ms")?;
    if !ceiling.is_finite() || ceiling <= 0.0 {
        return Err("--max-p95-ms must be finite and positive".into());
    }
    Ok(ceiling)
}

fn percentile(samples: &[f64], percent: usize) -> f64 {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable_by(f64::total_cmp);
    sorted[(sorted.len() * percent).div_ceil(100) - 1]
}

pub fn summarize(batches: &[Vec<f64>]) -> Summary {
    let medians: Vec<_> = batches.iter().map(|batch| percentile(batch, 50)).collect();
    let tails: Vec<_> = batches.iter().map(|batch| percentile(batch, 95)).collect();
    Summary {
        median_ms: percentile(&medians, 50),
        p95_ms: percentile(&tails, 50),
        max_ms: batches.iter().flatten().copied().fold(0.0, f64::max),
    }
}
