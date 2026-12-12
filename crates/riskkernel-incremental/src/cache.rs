use riskkernel_core::{Error, Result, Sum, dot};
use riskkernel_models::{Mean, Model};

#[derive(Clone, Debug)]
pub(crate) struct Ring {
    pub(crate) values: Vec<f64>,
    first: usize,
}

impl Ring {
    fn new(values: Vec<f64>) -> Self {
        Self { values, first: 0 }
    }

    pub(crate) fn chronological(&self) -> impl Iterator<Item = f64> + '_ {
        let (before, after) = self.values.split_at(self.first);
        after.iter().chain(before).copied()
    }

    fn shifted(&self, column: &[f64], delta: f64, name: &str) -> Result<Self> {
        let split = self.values.len() - self.first;
        let (before, after) = self.values.split_at(self.first);
        let values = before
            .iter()
            .zip(&column[split..])
            .chain(after.iter().zip(&column[..split]))
            .map(|(old, weight)| Error::finite(old + delta * weight, name))
            .collect::<Result<_>>()?;
        Ok(Self {
            values,
            first: self.first,
        })
    }

    fn shift_in_place(&mut self, column: &[f64], delta: f64, name: &str) -> Result<()> {
        let split = self.values.len() - self.first;
        let (before, after) = self.values.split_at_mut(self.first);
        for (value, weight) in before
            .iter_mut()
            .zip(&column[split..])
            .chain(after.iter_mut().zip(&column[..split]))
        {
            *value = Error::finite(*value + delta * weight, name)?;
        }
        Ok(())
    }

    fn roll(&self, value: f64, shift: f64) -> Result<Self> {
        let mut values = self.values.clone();
        if shift != 0.0 {
            for (i, value) in values.iter_mut().enumerate() {
                if i != self.first {
                    *value = Error::finite(*value + shift, "rolling centered projection")?;
                }
            }
        }
        values[self.first] = value;
        let first = (self.first + 1) % self.values.len();
        Ok(Self { values, first })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Cache {
    pub(crate) model_revision: u64,
    pub(crate) portfolio_revision: u64,
    pub(crate) mean: f64,
    mean_sum: Sum,
    pub(crate) variance: f64,
    gradient: Option<Vec<f64>>,
    pub(crate) losses: Ring,
    centered: Ring,
}

impl Cache {
    pub(crate) fn flat(model: &Model, portfolio_revision: u64) -> Self {
        Self {
            model_revision: model.revision(),
            portfolio_revision,
            mean: 0.0,
            mean_sum: Sum::default(),
            variance: 0.0,
            gradient: model.covariance_row(0).map(|row| vec![0.0; row.len()]),
            losses: Ring::new(vec![0.0; model.observations()]),
            centered: Ring::new(vec![0.0; model.observations()]),
        }
    }

    pub(crate) fn from_batch(
        model: &Model,
        exposures: &[f64],
        mean: Mean,
        portfolio_revision: u64,
    ) -> Result<Self> {
        let moments = model.moments(exposures, mean)?;
        let centered = (0..model.observations())
            .map(|row| {
                Error::finite(
                    Sum::of(
                        exposures
                            .iter()
                            .enumerate()
                            .map(|(i, x)| model.centered_column(i)[row] * x),
                    ),
                    "centered loss projection",
                )
            })
            .collect::<Result<_>>()?;
        let mut mean_sum = Sum::default();
        mean_sum.add(moments.mean);
        Ok(Self {
            model_revision: model.revision(),
            portfolio_revision,
            mean: moments.mean,
            mean_sum,
            variance: moments.variance,
            gradient: model
                .covariance_row(0)
                .is_some()
                .then_some(moments.gradient),
            losses: Ring::new(moments.losses),
            centered: Ring::new(centered),
        })
    }

    pub(crate) fn update(
        &self,
        model: &Model,
        mean: Mean,
        asset: usize,
        old: f64,
        new: f64,
    ) -> Result<Self> {
        let delta = Error::finite(new - old, "exposure delta")?;
        let losses = self
            .losses
            .shifted(model.raw_column(asset), -delta, "historical loss")?;
        let centered =
            self.centered
                .shifted(model.centered_column(asset), delta, "centered projection")?;
        let mut mean_sum = self.mean_sum;
        if mean == Mean::Estimated {
            mean_sum.add(-delta * model.means()[asset]);
        }
        let direct = Error::finite(centered_variance(&centered), "portfolio variance")?;
        let (gradient, variance) = match &self.gradient {
            Some(gradient) => {
                let row = model
                    .covariance_row(asset)
                    .expect("dense cache has dense model");
                let linear = (delta * gradient[asset]) * 2.0;
                let quadratic = (delta * row[asset]) * delta;
                let components = [self.variance, linear, quadratic];
                let recurrence = Sum::of(components);
                let scale = Sum::of(components.map(f64::abs));
                // Near-singular exposures need the squared Gram projection. This evaluation
                // avoids taking a square root of roundoff from subtractive cancellation.
                let variance = if recurrence.abs() <= 16.0 * f64::EPSILON * scale {
                    direct
                } else {
                    recurrence
                };
                let gradient = gradient
                    .iter()
                    .zip(row)
                    .map(|(g, cov)| Error::finite(g + delta * cov, "covariance product"))
                    .collect::<Result<_>>()?;
                (
                    Some(gradient),
                    Error::finite(variance, "portfolio variance")?,
                )
            }
            None => (None, direct),
        };
        Ok(Self {
            portfolio_revision: self.portfolio_revision,
            model_revision: self.model_revision,
            mean: Error::finite(mean_sum.total(), "mean loss")?,
            mean_sum,
            variance,
            gradient,
            losses,
            centered,
        })
    }

    pub(crate) fn update_basket(
        &self,
        model: &Model,
        mean: Mean,
        changes: impl Iterator<Item = (usize, f64, f64)>,
    ) -> Result<Self> {
        // Allocate scratch once. Updating successive gradient columns includes the
        // pairwise terms ΔxᵀΣΔx without constructing a dense basket vector.
        let mut candidate = self.clone();
        let mut recurrence = Sum::default();
        let mut scale = Sum::default();
        recurrence.add(self.variance);
        scale.add(self.variance.abs());
        for (asset, old, new) in changes {
            let delta = Error::finite(new - old, "basket exposure delta")?;
            candidate.losses.shift_in_place(
                model.raw_column(asset),
                -delta,
                "basket historical loss",
            )?;
            candidate.centered.shift_in_place(
                model.centered_column(asset),
                delta,
                "basket centered projection",
            )?;
            if mean == Mean::Estimated {
                candidate.mean_sum.add(-delta * model.means()[asset]);
            }
            if let Some(gradient) = &mut candidate.gradient {
                let row = model
                    .covariance_row(asset)
                    .expect("dense cache has dense model");
                let linear = (delta * gradient[asset]) * 2.0;
                let quadratic = (delta * row[asset]) * delta;
                for term in [linear, quadratic] {
                    recurrence.add(term);
                    scale.add(term.abs());
                }
                for (g, cov) in gradient.iter_mut().zip(row) {
                    *g = Error::finite(*g + delta * cov, "basket covariance product")?;
                }
            }
        }
        let direct = Error::finite(centered_variance(&candidate.centered), "basket variance")?;
        let variance = recurrence.total();
        candidate.variance = if candidate.gradient.is_none()
            || variance.abs() <= 16.0 * f64::EPSILON * scale.total()
        {
            direct
        } else {
            Error::finite(variance, "basket variance")?
        };
        candidate.mean = Error::finite(candidate.mean_sum.total(), "basket mean loss")?;
        Ok(candidate)
    }

    pub(crate) fn gradient(&self, model: &Model) -> Result<Vec<f64>> {
        if let Some(gradient) = &self.gradient {
            return Ok(gradient.clone());
        }
        let denominator = (model.observations() - 1) as f64;
        (0..model.assets())
            .map(|asset| {
                let value = Sum::of(
                    self.centered
                        .chronological()
                        .zip(model.centered_column(asset))
                        .map(|(p, r)| p * r),
                ) / denominator;
                Error::finite(value, "covariance product")
            })
            .collect()
    }

    pub(crate) fn roll(
        &self,
        old: &Model,
        model: &Model,
        added: &[f64],
        exposures: &[f64],
        mean: Mean,
        gradient: Option<Vec<f64>>,
    ) -> Result<Self> {
        let mean_shift = Sum::of(
            old.means()
                .iter()
                .zip(model.means())
                .zip(exposures)
                .map(|((old, new), x)| (old - new) * x),
        );
        let new_centered = Sum::of(
            added
                .iter()
                .zip(model.means())
                .zip(exposures)
                .map(|((r, m), x)| (r - m) * x),
        );
        let centered = self.centered.roll(
            Error::finite(new_centered, "rolling centered return")?,
            mean_shift,
        )?;
        let losses = self
            .losses
            .roll(Error::finite(-dot(added, exposures), "rolling loss")?, 0.0)?;
        let mut mean_sum = Sum::default();
        if mean == Mean::Estimated {
            mean_sum.add(-dot(model.means(), exposures));
        }
        let direct = Error::finite(centered_variance(&centered), "rolling data variance")?;
        let variance = match gradient.as_ref() {
            Some(gradient) => {
                let candidate = dot(exposures, gradient);
                if candidate.abs() <= 16.0 * f64::EPSILON * absolute_dot(exposures, gradient) {
                    direct
                } else {
                    candidate
                }
            }
            None => direct,
        };
        Ok(Self {
            portfolio_revision: self.portfolio_revision,
            model_revision: model.revision(),
            mean: Error::finite(mean_sum.total(), "rolling mean loss")?,
            mean_sum,
            variance: Error::finite(variance, "rolling portfolio variance")?,
            gradient,
            losses,
            centered,
        })
    }

    #[cfg(test)]
    pub(crate) fn bits(&self) -> Vec<u64> {
        [
            self.model_revision,
            self.portfolio_revision,
            self.mean.to_bits(),
            self.variance.to_bits(),
        ]
        .into_iter()
        .chain(self.mean_sum.bits())
        .chain(self.gradient.iter().flatten().map(|x| x.to_bits()))
        .chain([self.losses.first as u64, self.centered.first as u64])
        .chain(
            self.losses
                .values
                .iter()
                .chain(&self.centered.values)
                .map(|x| x.to_bits()),
        )
        .collect()
    }
}

pub(crate) fn absolute_dot(xs: &[f64], ys: &[f64]) -> f64 {
    Sum::of(xs.iter().zip(ys).map(|(x, y)| (x * y).abs()))
}

fn centered_variance(centered: &Ring) -> f64 {
    Sum::of(centered.chronological().map(|value| value * value))
        / (centered.values.len() - 1) as f64
}
