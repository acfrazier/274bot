use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Summary {
    pub median_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

impl Summary {
    pub fn within(&self, ceiling: f64) -> bool {
        self.p95_ms.is_finite() && self.p95_ms <= ceiling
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
