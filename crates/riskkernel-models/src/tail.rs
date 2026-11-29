use crate::Confidence;
use riskkernel_core::{Error, Result, Sum};
use serde::Serialize;

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Tail {
    pub var: f64,
    pub es: f64,
}

#[derive(Debug, Serialize)]
pub struct Empirical {
    #[serde(flatten)]
    pub tail: Tail,
    pub scenarios: usize,
    pub nominal_tail_mass: f64,
    pub tail_count: usize,
    pub thin_tail: bool,
}

pub fn empirical(
    losses: &[f64],
    levels: &[Confidence],
    thin_threshold: f64,
) -> Result<Vec<Empirical>> {
    if losses.is_empty() || losses.iter().any(|loss| !loss.is_finite()) {
        return Err(Error::numerical(
            "empirical tail requires nonempty, finite losses",
        ));
    }
    let mut sorted = losses.to_vec();
    sorted.sort_by(f64::total_cmp);
    scores_sorted(&sorted, losses.len(), levels, thin_threshold)
}

pub fn scores_sorted(
    suffix: &[f64],
    total: usize,
    levels: &[Confidence],
    thin_threshold: f64,
) -> Result<Vec<Empirical>> {
    let offset = total
        .checked_sub(suffix.len())
        .ok_or_else(|| Error::numerical("invalid tail suffix length"))?;
    if total == 0 {
        return Err(Error::numerical("empty tail"));
    }
    levels
        .iter()
        .map(|level| {
            let rank = level.rank(total);
            let var_index = rank
                .var_index
                .checked_sub(offset)
                .ok_or_else(|| Error::numerical("VaR rank outside retained tail"))?;
            let es_index = rank.es_index - offset;
            let var = suffix[var_index];
            let first = suffix[es_index];
            let values = &suffix[es_index + 1..];
            let es = if values.is_empty() || first == suffix[suffix.len() - 1] {
                first
            } else {
                let sum = Sum::of(
                    std::iter::once(rank.first_weight * first).chain(values.iter().copied()),
                );
                if sum.is_finite() {
                    sum / rank.tail_mass
                } else {
                    Sum::of(
                        std::iter::once((rank.first_weight / rank.tail_mass) * first)
                            .chain(values.iter().map(|value| value / rank.tail_mass)),
                    )
                }
            };
            Ok(Empirical {
                tail: Tail {
                    var: Error::finite(var, "empirical VaR")?,
                    es: Error::finite(es, "empirical ES")?,
                },
                scenarios: total,
                nominal_tail_mass: rank.tail_mass,
                tail_count: total - rank.es_index,
                thin_tail: rank.tail_mass < thin_threshold,
            })
        })
        .collect()
}

pub fn normal_quantile(alpha: f64) -> f64 {
    let sign = if alpha < 0.5 { -1.0 } else { 1.0 };
    sign * normal_magnitude(alpha.min(1.0 - alpha), (2.0 * (alpha - 0.5)).abs())
}

fn normal_magnitude(tail: f64, centered: f64) -> f64 {
    if centered == 0.0 {
        return 0.0;
    }
    let mut lo = 0.0;
    // erf(z/√2) grows with slope close to one near zero. Starting on the
    // corresponding probability scale preserves accuracy next to the median.
    let mut hi = if tail > 0.25 { 2.0 * centered } else { 40.0 };
    for _ in 0..114 {
        let mid = (lo + hi) * 0.5;
        let z = mid * std::f64::consts::FRAC_1_SQRT_2;
        let too_low = if tail > 0.25 {
            libm::erf(z) < centered
        } else if tail < f64::MIN_POSITIVE && mid > 34.0 {
            normal_log_tail(mid) > tail.ln()
        } else {
            0.5 * libm::erfc(z) > tail
        };
        if too_low {
            lo = mid;
        } else {
            hi = mid;
        }
        if lo == hi || mid == (lo + hi) * 0.5 {
            break;
        }
    }
    (lo + hi) * 0.5
}

// Asymptotic Mills ratio. This branch is used only in the extreme tail, where
// direct erfc rounds to a subnormal before the probability comparison.
fn normal_log_tail(z: f64) -> f64 {
    let inverse_squared = 1.0 / (z * z);
    let mut term = 1.0;
    let mut series = term;
    for i in 1..=9 {
        term *= -f64::from(2 * i - 1) * inverse_squared;
        series += term;
    }
    -0.5 * z * z - z.ln() - 0.5 * std::f64::consts::TAU.ln() + series.ln()
}

#[derive(Clone, Copy, Debug)]
pub struct GaussianCoefficients {
    z: f64,
    upper_tail_mean: f64,
}

impl GaussianCoefficients {
    pub fn new(confidence: &Confidence) -> Self {
        let alpha = confidence.value();
        let survival = confidence.survival();
        let z = if confidence.upper_half() {
            normal_magnitude(survival, confidence.centered_probability())
        } else {
            -normal_magnitude(alpha, confidence.centered_probability())
        };
        let density = (-0.5 * z * z).exp() / std::f64::consts::TAU.sqrt();
        Self {
            z,
            upper_tail_mean: density / survival,
        }
    }

    pub fn risk(self, mean: f64, volatility: f64) -> Result<Tail> {
        if !volatility.is_finite() || volatility < 0.0 {
            return Err(Error::input(
                "Gaussian volatility must be finite and nonnegative",
            ));
        }
        if volatility == 0.0 {
            let mean = Error::finite(mean, "mean loss")?;
            return Ok(Tail {
                var: mean,
                es: mean,
            });
        }
        let var = Error::finite(mean + volatility * self.z, "Gaussian VaR")?;
        let es = Error::finite(mean + volatility * self.upper_tail_mean, "Gaussian ES")?;
        Ok(Tail { var, es })
    }
}

pub fn gaussian(mean: f64, volatility: f64, confidence: &Confidence) -> Result<Tail> {
    GaussianCoefficients::new(confidence).risk(mean, volatility)
}
