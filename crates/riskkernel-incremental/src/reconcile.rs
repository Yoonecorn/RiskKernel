use crate::cache::{Cache, absolute_dot};
use riskkernel_core::{Error, Portfolio, Result, Sum};
use riskkernel_models::Model;
use serde::Serialize;

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Deviation {
    pub max_absolute: f64,
    pub max_scaled: f64,
    pub max_tolerance_ratio: f64,
}

impl Deviation {
    fn include(
        &mut self,
        quantity: &str,
        actual: f64,
        expected: f64,
        scale: f64,
        atol: f64,
    ) -> Result<()> {
        const UNIT_ROUNDOFF: f64 = f64::EPSILON / 2.0;
        const RTOL: f64 = 1e-10;
        let error = (actual - expected).abs();
        let tolerance = atol + RTOL * scale;
        if !error.is_finite() || !scale.is_finite() || error > tolerance {
            return Err(Error::new(
                6,
                format!(
                    "material {quantity} mismatch: actual={actual:e}, batch={expected:e}, scale={scale:e}, error={error:e}, tolerance={tolerance:e}",
                ),
            ));
        }
        let fraction = |reference| {
            if reference > 0.0 {
                error / reference
            } else {
                0.0
            }
        };
        self.max_absolute = self.max_absolute.max(error);
        let units = fraction(UNIT_ROUNDOFF * scale);
        self.max_scaled = self.max_scaled.max(units.min(f64::MAX));
        self.max_tolerance_ratio = self.max_tolerance_ratio.max(fraction(tolerance));
        Ok(())
    }

    pub fn merge(&mut self, other: &Self) {
        self.max_absolute = self.max_absolute.max(other.max_absolute);
        self.max_scaled = self.max_scaled.max(other.max_scaled);
        self.max_tolerance_ratio = self.max_tolerance_ratio.max(other.max_tolerance_ratio);
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Drift {
    pub mean: Deviation,
    pub variance: Deviation,
    pub volatility: Deviation,
    pub gradient: Deviation,
    pub losses: Deviation,
    pub exposure: Deviation,
    pub nav: Deviation,
}

impl Drift {
    pub fn merge(&mut self, other: &Self) {
        self.mean.merge(&other.mean);
        self.variance.merge(&other.variance);
        self.volatility.merge(&other.volatility);
        self.gradient.merge(&other.gradient);
        self.losses.merge(&other.losses);
        self.exposure.merge(&other.exposure);
        self.nav.merge(&other.nav);
    }
}

pub(crate) fn compare(
    actual: &Cache,
    expected: &Cache,
    model: &Model,
    exposures: &[f64],
    portfolio: &Portfolio,
    actual_gradient: &[f64],
    expected_gradient: &[f64],
) -> Result<Drift> {
    let mut drift = Drift::default();
    let totals = portfolio.exposure();
    let cash = portfolio.cash();
    let atol = 1e-9 * totals.gross + 1e-9 * cash.abs();
    drift.mean.include(
        "mean",
        actual.mean,
        expected.mean,
        absolute_dot(exposures, model.means()),
        atol,
    )?;
    let variance_scale = model.variance_scale(exposures);
    let denom = model.observations() as f64 - 1.0;
    let volatility_scale = variance_scale.sqrt();
    drift.variance.include(
        "variance",
        actual.variance,
        expected.variance,
        variance_scale,
        atol,
    )?;
    // A candidate with tiny negative variance is eligible for rebuilding if its absolute
    // variance drift passes and the observable volatility at the PSD boundary agrees.
    drift.volatility.include(
        "volatility",
        actual.variance.max(0.0).sqrt(),
        expected.variance.sqrt(),
        volatility_scale,
        atol,
    )?;
    let is_dense = model.covariance_row(0).is_some();
    let mut absolute_projection = vec![Sum::default(); model.observations()];
    let mut loss_scale = vec![Sum::default(); model.observations()];
    for (asset, x) in exposures.iter().enumerate() {
        for (v, r) in loss_scale.iter_mut().zip(model.raw_column(asset)) {
            v.add((r * x).abs());
        }
        if !is_dense {
            for (v, r) in absolute_projection
                .iter_mut()
                .zip(model.centered_column(asset))
            {
                v.add((r * x).abs());
            }
        }
    }
    for (asset, (&actual, &expected)) in actual_gradient.iter().zip(expected_gradient).enumerate() {
        let scale = match model.covariance_row(asset) {
            Some(row) => absolute_dot(row, exposures),
            None => {
                Sum::of(
                    absolute_projection
                        .iter()
                        .zip(model.centered_column(asset))
                        .map(|(projection, r)| (projection.total() * r).abs()),
                ) / denom
            }
        };
        drift
            .gradient
            .include("covariance product", actual, expected, scale, 1e-12)?;
    }
    for ((actual, expected), scale) in actual
        .losses
        .chronological()
        .zip(expected.losses.chronological())
        .zip(loss_scale)
    {
        drift
            .losses
            .include("historical loss", actual, expected, scale.total(), atol)?;
    }
    let fresh_long = Sum::of(
        portfolio
            .holdings()
            .iter()
            .map(|p| (p.quantity * p.mark).max(0.0)),
    );
    let fresh_short = Sum::of(
        portfolio
            .holdings()
            .iter()
            .map(|p| (-p.quantity * p.mark).max(0.0)),
    );
    let fresh_net = Sum::of(portfolio.holdings().iter().map(|p| p.quantity * p.mark));
    for (actual, expected) in [
        (totals.long, fresh_long),
        (totals.short, fresh_short),
        (totals.net, fresh_net),
        (totals.gross, fresh_long + fresh_short),
    ] {
        drift.exposure.include(
            "exposure aggregate",
            actual,
            expected,
            fresh_long + fresh_short,
            atol,
        )?;
    }
    let fresh_nav = Sum::of([cash, fresh_net]);
    drift.nav.include(
        "NAV",
        portfolio.nav(),
        fresh_nav,
        fresh_long + fresh_short + cash.abs(),
        atol,
    )?;
    Ok(drift)
}
