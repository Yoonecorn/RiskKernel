#![forbid(unsafe_code)]

mod confidence;
mod tail;

pub use confidence::{Confidence, Rank};
pub use tail::{
    Empirical, GaussianCoefficients, Tail, empirical, gaussian, normal_quantile, scores_sorted,
};

use riskkernel_core::{Error, Result, Sum, dot};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Representation {
    Dense,
    Data,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mean {
    Estimated,
    Zero,
}

#[derive(Clone, Debug)]
pub struct Model {
    revision: u64,
    representation: Representation,
    observations: usize,
    means: Vec<f64>,
    raw: Vec<f64>,
    centered: Vec<f64>,
    covariance: Option<Vec<f64>>,
}

#[derive(Clone, Debug)]
pub struct Moments {
    pub mean: f64,
    pub variance: f64,
    pub gradient: Vec<f64>,
    pub losses: Vec<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Contribution {
    pub marginal: f64,
    pub dollars: f64,
    pub nav_fraction: Option<f64>,
    pub risk_share: f64,
}

impl Model {
    pub fn fit(rows: &[Vec<f64>], representation: Representation, revision: u64) -> Result<Self> {
        Self::fit_using(rows, representation, revision, None)
    }

    pub fn roll_dense(
        &self,
        replacement: &[Vec<f64>],
        revision: u64,
        exposures: &[f64],
        previous_gradient: &[f64],
    ) -> Result<Option<(Self, Vec<f64>)>> {
        let n = self.assets();
        if self.representation != Representation::Dense
            || revision <= self.revision
            || replacement.len() != self.observations
            || replacement.iter().any(|row| row.len() != n)
            || previous_gradient.len() != n
        {
            return Err(Error::input(
                "invalid dense rolling model dimensions or revision",
            ));
        }
        self.check_exposures(exposures)?;
        let removed: Vec<_> = (0..n).map(|asset| self.raw_column(asset)[0]).collect();
        for asset in 0..n {
            if replacement[..self.observations - 1]
                .iter()
                .zip(&self.raw_column(asset)[1..])
                .any(|(row, previous)| row[asset].to_bits() != previous.to_bits())
            {
                return Err(Error::input(
                    "rolling window must replace only the oldest observation",
                ));
            }
        }
        let added = replacement.last().unwrap();
        let t = self.observations as f64;
        let remove_weight = (t / (t - 1.0)) / (t - 1.0);
        let add_weight = 1.0 / t;
        let removed_delta: Vec<_> = removed
            .iter()
            .zip(self.means())
            .map(|(r, m)| r - m)
            .collect();
        let added_delta: Vec<_> = added
            .iter()
            .zip(self.means())
            .zip(&removed_delta)
            .map(|((r, m), e)| r - (m - e / (t - 1.0)))
            .collect();
        let cells = n
            .checked_mul(n)
            .ok_or_else(|| Error::new(7, "rolling covariance dimensions overflow"))?;
        let mut covariance = storage(cells)?;
        for i in 0..n {
            let old = self.covariance_row(i).expect("dense model has covariance");
            for j in 0..=i {
                let downdated = old[j] - (remove_weight * removed_delta[i]) * removed_delta[j];
                let updated = downdated + (add_weight * added_delta[i]) * added_delta[j];
                Error::finite(updated, "rolling covariance")?;
                if i == j && (downdated < 0.0 || updated < 0.0) {
                    return Ok(None);
                }
                covariance[i * n + j] = updated;
                covariance[j * n + i] = updated;
            }
        }
        let removed_projection = remove_weight * dot(&removed_delta, exposures);
        let added_projection = add_weight * dot(&added_delta, exposures);
        let gradient = previous_gradient
            .iter()
            .zip(removed_delta)
            .zip(added_delta)
            .map(|((g, removed), added)| {
                Error::finite(
                    g - removed_projection * removed + added_projection * added,
                    "rolling covariance product",
                )
            })
            .collect::<Result<_>>()?;
        Ok(Some((
            Self::fit_using(
                replacement,
                Representation::Dense,
                revision,
                Some(covariance),
            )?,
            gradient,
        )))
    }

    fn fit_using(
        rows: &[Vec<f64>],
        representation: Representation,
        revision: u64,
        covariance: Option<Vec<f64>>,
    ) -> Result<Self> {
        let t = rows.len();
        let n = rows.first().map_or(0, Vec::len);
        if n == 0 || t < 2 || rows.iter().any(|row| row.len() != n) {
            return Err(Error::numerical(
                "model requires a nonempty rectangular matrix with at least two observations",
            ));
        }
        let cells = n
            .checked_mul(t)
            .ok_or_else(|| Error::new(7, "history dimensions overflow"))?;
        let mut raw = storage(cells)?;
        let mut centered = storage(cells)?;
        let mut means = Vec::new();
        for i in 0..n {
            let column = &mut raw[i * t..(i + 1) * t];
            for (value, row) in column.iter_mut().zip(rows) {
                *value = row[i];
                if !value.is_finite() || *value < -1.0 {
                    return Err(Error::input(
                        "market returns must be finite and at least -1",
                    ));
                }
            }
            let mean = Error::finite(
                Sum::of(column.iter().map(|value| value / t as f64)),
                "mean return",
            )?;
            means.push(mean);
            for (centered, raw) in centered[i * t..(i + 1) * t].iter_mut().zip(column) {
                *centered = Error::finite(*raw - mean, "centered return")?;
            }
        }
        let covariance = match (representation, covariance) {
            (Representation::Data, _) => None,
            (Representation::Dense, Some(values)) => {
                if n.checked_mul(n) != Some(values.len()) {
                    return Err(Error::numerical("rolling covariance dimension mismatch"));
                }
                for i in 0..n {
                    if values[i * n + i] < 0.0
                        || (0..=i).any(|j| {
                            !values[i * n + j].is_finite()
                                || values[i * n + j].to_bits() != values[j * n + i].to_bits()
                        })
                    {
                        return Err(Error::numerical(
                            "rolling covariance must be finite, symmetric and have nonnegative variances",
                        ));
                    }
                }
                Some(values)
            }
            (Representation::Dense, None) => {
                let cells = n
                    .checked_mul(n)
                    .ok_or_else(|| Error::new(7, "dense covariance dimensions overflow"))?;
                let mut cov = storage(cells)?;
                for i in 0..n {
                    for j in 0..=i {
                        let value = Error::finite(
                            sample_dot(
                                &centered[i * t..(i + 1) * t],
                                &centered[j * t..(j + 1) * t],
                                (t - 1) as f64,
                            ),
                            "sample covariance",
                        )?;
                        cov[i * n + j] = value;
                        cov[j * n + i] = value;
                    }
                }
                Some(cov)
            }
        };
        Ok(Self {
            revision,
            representation,
            observations: t,
            means,
            raw,
            centered,
            covariance,
        })
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn representation(&self) -> Representation {
        self.representation
    }

    pub fn assets(&self) -> usize {
        self.means.len()
    }

    pub fn observations(&self) -> usize {
        self.observations
    }

    pub fn means(&self) -> &[f64] {
        &self.means
    }

    pub fn raw_column(&self, asset: usize) -> &[f64] {
        let t = self.observations;
        &self.raw[asset * t..(asset + 1) * t]
    }

    pub fn centered_column(&self, asset: usize) -> &[f64] {
        let t = self.observations;
        &self.centered[asset * t..(asset + 1) * t]
    }

    /// Centered returns in column-major order. Each asset is one contiguous column.
    pub fn centered_matrix(&self) -> &[f64] {
        &self.centered
    }

    pub fn covariance_row(&self, asset: usize) -> Option<&[f64]> {
        let n = self.assets();
        self.covariance
            .as_ref()
            .map(|cov| &cov[asset * n..(asset + 1) * n])
    }

    pub fn logical_bytes(&self) -> usize {
        (self.means.capacity()
            + self.raw.capacity()
            + self.centered.capacity()
            + self.covariance.as_ref().map_or(0, Vec::capacity))
            * size_of::<f64>()
    }

    pub fn losses(&self, exposures: &[f64]) -> Result<Vec<f64>> {
        self.project(exposures, false, -1.0)
    }

    fn project(&self, exposures: &[f64], centered: bool, sign: f64) -> Result<Vec<f64>> {
        self.check_exposures(exposures)?;
        let mut values = vec![Sum::default(); self.observations];
        for (i, exposure) in exposures.iter().enumerate().filter(|(_, x)| **x != 0.0) {
            let column = if centered {
                self.centered_column(i)
            } else {
                self.raw_column(i)
            };
            for (value, r) in values.iter_mut().zip(column) {
                value.add(sign * exposure * r);
            }
        }
        values
            .into_iter()
            .map(|value| Error::finite(value.total(), "projected return"))
            .collect()
    }

    fn check_exposures(&self, exposures: &[f64]) -> Result<()> {
        if exposures.len() != self.assets() || exposures.iter().any(|x| !x.is_finite()) {
            return Err(Error::input(
                "exposures must be finite and match the fitted universe",
            ));
        }
        Ok(())
    }

    pub fn moments(&self, exposures: &[f64], mean: Mean) -> Result<Moments> {
        let losses = self.losses(exposures)?;
        let centered = self.project(exposures, true, 1.0)?;
        let denominator = (self.observations - 1) as f64;
        let mut gradient = Vec::with_capacity(exposures.len());
        for i in 0..exposures.len() {
            let g = if let Some(row) = self.covariance_row(i) {
                dot(row, exposures)
            } else {
                sample_dot(&centered, self.centered_column(i), denominator)
            };
            gradient.push(Error::finite(g, "covariance product")?);
        }
        let data_variance = Error::finite(
            sample_dot(&centered, &centered, denominator),
            "data variance",
        )?;
        let variance = if self.representation == Representation::Dense {
            let dense = Error::finite(dot(exposures, &gradient), "portfolio variance")?;
            // Cancellation can dominate a near-perfect hedge. Use the PSD Gram projection
            // only when the near-zero dense result is within rounding error of it.
            if dense < 0.0 || (dense - data_variance).abs() > 1e-12 * data_variance {
                let bound = (16.0 * f64::EPSILON) * self.variance_scale(exposures);
                if (dense - data_variance).abs() <= bound {
                    data_variance
                } else {
                    return Err(Error::numerical("dense and projected variance disagree"));
                }
            } else {
                dense
            }
        } else {
            data_variance
        };
        if variance < 0.0 {
            return Err(Error::numerical("negative sample portfolio variance"));
        }
        let mean = Error::finite(
            if mean == Mean::Estimated {
                -dot(exposures, &self.means)
            } else {
                0.0
            },
            "mean loss",
        )?;
        Ok(Moments {
            mean,
            variance,
            gradient,
            losses,
        })
    }

    pub fn variance_scale(&self, exposures: &[f64]) -> f64 {
        if let Some(covariance) = &self.covariance {
            let n = self.assets();
            Sum::of(covariance.chunks_exact(n).zip(exposures).map(|(row, xi)| {
                Sum::of(
                    row.iter()
                        .zip(exposures)
                        .map(|(cov, xj)| (xi * cov * xj).abs()),
                )
            }))
        } else {
            // The absolute Gram product gives a conservative bound without building Σ.
            Sum::of((0..self.observations).map(|t| {
                let value = Sum::of(
                    exposures
                        .iter()
                        .enumerate()
                        .map(|(i, x)| (x * self.centered_column(i)[t]).abs()),
                );
                value * value
            })) / (self.observations - 1) as f64
        }
    }
}

fn sample_dot(left: &[f64], right: &[f64], denominator: f64) -> f64 {
    let ordinary = dot(left, right);
    if ordinary.is_finite() {
        ordinary / denominator
    } else {
        let scale = denominator.sqrt();
        Sum::of(
            left.iter()
                .zip(right)
                .map(|(x, y)| (x / scale) * (y / scale)),
        )
    }
}

fn storage(cells: usize) -> Result<Vec<f64>> {
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(cells)
        .map_err(|_| Error::new(7, "could not reserve model storage"))?;
    buffer.resize(cells, 0.0);
    Ok(buffer)
}

pub fn contributions(
    exposures: &[f64],
    moments: &Moments,
    nav: f64,
) -> Result<Option<Vec<Contribution>>> {
    if exposures.len() != moments.gradient.len() {
        return Err(Error::input(
            "contributions require aligned exposures and covariance product",
        ));
    }
    let volatility = moments.variance.sqrt();
    if volatility == 0.0 {
        return Ok(None);
    }
    let rows = exposures
        .iter()
        .zip(&moments.gradient)
        .map(|(x, g)| {
            let marginal = Error::finite(g / volatility, "marginal volatility contribution")?;
            let dollars = Error::finite(x * marginal, "dollar contribution")?;
            Ok(Contribution {
                marginal,
                dollars,
                nav_fraction: (nav > 0.0)
                    .then(|| Error::finite(dollars / nav, "relative contribution"))
                    .transpose()?,
                risk_share: Error::finite(dollars / volatility, "risk share")?,
            })
        })
        .collect::<Result<_>>()?;
    Ok(Some(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_tail_boundaries_and_signed_losses() {
        for (size, level, var, es) in [
            (100, "0.57", 57.0, 79.0),
            (100, "0.99", 99.0, 100.0),
            (100, "0.995", 100.0, 100.0),
            (100, "0.975", 98.0, 99.2),
            (2150, "0.94", 2021.0, 2086.0),
        ] {
            let losses: Vec<_> = (1..=size).map(|x| f64::from(x - 2200)).collect();
            let confidence = Confidence::decimal(level).unwrap();
            let result = empirical(&losses, &[confidence], 20.0).unwrap();
            assert_eq!(result[0].tail.var, var - 2200.0);
            assert!((result[0].tail.es - (es - 2200.0)).abs() < 1e-12);
        }
        let decimal = Confidence::decimal("0.570000000000000000001").unwrap();
        assert_eq!(decimal.rank(100).var_index, 57);
        assert_eq!(Confidence::binary(0.94).unwrap().rank(2150).var_index, 2020);
        let single = empirical(&[-5.0], &[decimal], 20.0).unwrap();
        assert_eq!(single[0].tail.var, -5.0);
        assert_eq!(single[0].tail.es, -5.0);
    }

    #[test]
    fn sample_normalization_can_precede_an_overflowing_sum() {
        let rows = vec![vec![0.0], vec![1.5e154], vec![0.0], vec![1.5e154]];
        for representation in [Representation::Dense, Representation::Data] {
            let moments = Model::fit(&rows, representation, 1)
                .unwrap()
                .moments(&[1.0], Mean::Estimated)
                .unwrap();
            assert!((moments.variance / 7.5e307 - 1.0).abs() < 1e-14);
        }
    }

    #[test]
    fn singular_matrix_and_variance_identity() {
        let rows = vec![vec![0.01, 0.02, -0.01], vec![-0.01, -0.02, 0.03]];
        let x = [1e6, -5e5, 4.0];
        let dense = Model::fit(&rows, Representation::Dense, 1)
            .unwrap()
            .moments(&x, Mean::Estimated)
            .unwrap();
        let data = Model::fit(&rows, Representation::Data, 1)
            .unwrap()
            .moments(&x, Mean::Estimated)
            .unwrap();
        assert!((dense.variance - data.variance).abs() < 1e-8);
        assert!((data.variance - 0.0128).abs() < 1e-12);
        assert!((data.mean + 0.04).abs() < 1e-12);
        assert!((data.variance - (data.losses[0] - data.losses[1]).powi(2) / 2.0).abs() < 1e-12);
    }
}
