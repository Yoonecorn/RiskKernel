#![forbid(unsafe_code)]

mod cache;
mod reconcile;

use cache::Cache;
use riskkernel_core::{Action, Date, Error, Event, Mutation, Portfolio, Result};
use riskkernel_models::{Mean, Model, Moments, Representation};
use serde::Serialize;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

pub use reconcile::{Deviation, Drift};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelUpdate {
    Static,
    Rolling,
}

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub window: usize,
    pub representation: Representation,
    pub mean: Mean,
    pub model_update: ModelUpdate,
    pub rebuild_every: usize,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct StateSummary {
    pub mean: f64,
    pub variance: f64,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RebuildReason {
    Cadence,
    NegativeVariance,
    NegativeDiagonal,
    NonFiniteCandidate,
    ModelRefresh,
    Manual,
}

#[derive(Clone, Debug, Serialize)]
pub struct Rebuild {
    pub reason: RebuildReason,
    pub drift: Drift,
}

#[derive(Clone, Debug, Serialize)]
pub struct Applied {
    pub rebuild: Option<Rebuild>,
}

#[derive(Debug)]
struct Observation {
    date: Date,
    returns: Vec<f64>,
}

type Window = VecDeque<Arc<Observation>>;

#[derive(Clone, Debug)]
pub struct Engine {
    config: Config,
    portfolio: Portfolio,
    universe: Arc<[String]>,
    holding_assets: Arc<[usize]>,
    exposures: Vec<f64>,
    market: Window,
    fitted: Window,
    model: Arc<Model>,
    covariance_rolled: bool,
    cache: Cache,
    accepted: usize,
    last_sequence: Option<u64>,
}

impl Engine {
    pub fn new(
        portfolio: Portfolio,
        universe: Vec<String>,
        dates: Vec<Date>,
        rows: Vec<Vec<f64>>,
        config: Config,
    ) -> Result<Self> {
        if universe.is_empty()
            || universe.iter().any(|id| id.trim().is_empty())
            || universe.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err(Error::input(
                "market universe must be nonempty, canonical and unique",
            ));
        }
        if config.window < 2 || config.window > rows.len() {
            return Err(Error::numerical(
                "model window needs at least two available dates",
            ));
        }
        if dates.len() != rows.len()
            || dates.windows(2).any(|pair| pair[0] >= pair[1])
            || dates.last().is_none_or(|last| *last > portfolio.as_of)
        {
            return Err(Error::input(
                "initial model dates must be aligned, increasing and known at import",
            ));
        }
        for row in &rows {
            validate_observation(row, universe.len())?;
        }
        let exposures = portfolio.universe_exposures(&universe)?;
        let holding_assets = portfolio
            .holdings()
            .iter()
            .map(|position| {
                universe
                    .binary_search(&position.id)
                    .expect("checked by universe_exposures")
            })
            .collect::<Vec<_>>();
        let market: Window = dates
            .into_iter()
            .zip(rows)
            .rev()
            .take(config.window)
            .map(|(date, returns)| Arc::new(Observation { date, returns }))
            .rev()
            .collect();
        let model = Arc::new(fit(&market, config.representation, 1)?);
        let cache = Cache::from_batch(&model, &exposures, config.mean, portfolio.revision)?;
        Ok(Self {
            config,
            portfolio,
            universe: universe.into(),
            holding_assets: holding_assets.into(),
            exposures,
            fitted: market.clone(),
            market,
            model,
            covariance_rolled: false,
            cache,
            accepted: 0,
            last_sequence: None,
        })
    }

    pub fn portfolio(&self) -> &Portfolio {
        &self.portfolio
    }

    pub fn exposures(&self) -> &[f64] {
        &self.exposures
    }

    pub fn universe(&self) -> &[String] {
        &self.universe
    }

    pub fn model(&self) -> &Arc<Model> {
        &self.model
    }

    pub fn history_end(&self) -> &Date {
        &self.fitted.back().expect("nonempty fitted window").date
    }

    pub fn observed_end(&self) -> &Date {
        &self.market.back().expect("nonempty market window").date
    }

    pub fn last_sequence(&self) -> Option<u64> {
        self.last_sequence
    }

    pub fn summary(&self) -> Result<StateSummary> {
        self.check_cache()?;
        Ok(StateSummary {
            mean: self.cache.mean,
            variance: self.cache.variance,
        })
    }

    /// Returns finite historical losses in ring order for order-insensitive tail aggregation.
    /// Use `moments()` to obtain losses in chronological order.
    pub fn losses(&self) -> Result<&[f64]> {
        self.check_cache()?;
        Ok(&self.cache.losses.values)
    }

    pub fn moments(&self) -> Result<Moments> {
        self.check_cache()?;
        Ok(Moments {
            mean: self.cache.mean,
            variance: self.cache.variance,
            gradient: self.cache.gradient(&self.model)?,
            losses: self.cache.losses.chronological().collect(),
        })
    }

    pub fn apply(&mut self, event: &Event) -> Result<Applied> {
        if self
            .last_sequence
            .is_some_and(|last| event.sequence <= last)
            || event.date < self.portfolio.as_of
        {
            return Err(Error::input(format!(
                "event {} is out of sequence or date order",
                event.sequence
            )));
        }
        let applied = match &event.action {
            Action::Portfolio(mutation) => self.apply_mutation(mutation),
            Action::Observation { date, values } => self.observe(&event.date, date, values),
            Action::Refresh => self.refresh(),
        }?;
        self.last_sequence = Some(event.sequence);
        self.portfolio.as_of = event.date.clone();
        Ok(applied)
    }

    pub fn apply_mutation(&mut self, mutation: &Mutation) -> Result<Applied> {
        self.check_cache()?;
        let next = self.next()?;
        let saved = self.portfolio.prepare(mutation)?;
        let exposure = saved
            .exposure
            .map(|(holding, x)| (self.holding_assets[holding], x));
        let cache_update = if saved.is_flat() && !self.portfolio.is_flat() {
            Ok(Some(Cache::flat(&self.model, next.portfolio_revision)))
        } else {
            exposure
                .filter(|(asset, x)| self.exposures[*asset].to_bits() != x.to_bits())
                .map(|(asset, x)| {
                    let old = self.exposures[asset];
                    if delta_erases_exposure(old, x) {
                        let exposures = self.exposures_with_changes([(asset, x)]);
                        Cache::from_batch(
                            &self.model,
                            &exposures,
                            self.config.mean,
                            next.portfolio_revision,
                        )
                    } else {
                        self.cache
                            .update(&self.model, self.config.mean, asset, old, x)
                    }
                })
                .transpose()
        };
        let mut staged = StagedCache::new(cache_update, &next)?;
        if let Some(reason) = staged.reason {
            let mut proposed = self.portfolio.clone();
            proposed.apply(mutation)?;
            let exposures = self.exposures_with_changes(exposure);
            self.stage_rebuild(&mut staged, reason, &proposed, &exposures)?;
        }

        // No operations after this point can reject an event.
        self.portfolio.commit(saved);
        if let Some((asset, x)) = exposure {
            self.exposures[asset] = x;
        }
        Ok(self.commit_cache(staged, next))
    }

    /// Applies an ordered group of portfolio mutations at the current date.
    ///
    /// A successful basket advances portfolio revision and rebuild cadence once.
    /// Event-file sequence and as-of date stay at their previous values. All
    /// accounting is staged and validated in input order. Risk caches see the final
    /// exposure per affected asset. An empty basket or any invalid leg is rejected.
    pub fn apply_basket(&mut self, mutations: &[Mutation]) -> Result<Applied> {
        self.check_cache()?;
        match mutations {
            [] => return Err(Error::input("basket must contain at least one mutation")),
            [mutation] => return self.apply_mutation(mutation),
            _ => {}
        }
        let next = self.next()?;
        let mut proposed = self.portfolio.clone();
        let mut positions = BTreeMap::new();
        for (index, mutation) in mutations.iter().enumerate() {
            // Core stages each leg against the working accounting state. Reset its
            // staging revision since only the enclosing basket is committed.
            proposed.revision = self.portfolio.revision;
            let change = proposed
                .prepare(mutation)
                .map_err(|err| Error::new(err.code, format!("basket leg {}: {err}", index + 1)))?;
            if let Some((holding, x)) = change.exposure {
                positions.insert(self.holding_assets[holding], x);
            }
            proposed.commit(change);
        }
        positions.retain(|asset, x| self.exposures[*asset].to_bits() != x.to_bits());
        let updates = || positions.iter().map(|(&asset, &x)| (asset, x));
        let cache = if proposed.is_flat() && !self.portfolio.is_flat() {
            Ok(Some(Cache::flat(&self.model, next.portfolio_revision)))
        } else if positions.is_empty() {
            Ok(None)
        } else if updates().any(|(asset, x)| delta_erases_exposure(self.exposures[asset], x)) {
            let exposures = self.exposures_with_changes(updates());
            Cache::from_batch(
                &self.model,
                &exposures,
                self.config.mean,
                next.portfolio_revision,
            )
            .map(Some)
        } else {
            let changes = updates().map(|(asset, x)| (asset, self.exposures[asset], x));
            self.cache
                .update_basket(&self.model, self.config.mean, changes)
                .map(Some)
        };
        let mut staged = StagedCache::new(cache, &next)?;
        if let Some(reason) = staged.reason {
            let exposures = self.exposures_with_changes(updates());
            self.stage_rebuild(&mut staged, reason, &proposed, &exposures)?;
        }

        self.portfolio = proposed;
        for (asset, x) in positions {
            self.exposures[asset] = x;
        }
        Ok(self.commit_cache(staged, next))
    }

    fn exposures_with_changes(&self, changes: impl IntoIterator<Item = (usize, f64)>) -> Vec<f64> {
        let mut exposures = self.exposures.clone();
        for (asset, x) in changes {
            exposures[asset] = x;
        }
        exposures
    }

    fn stage_rebuild(
        &self,
        staged: &mut StagedCache,
        reason: RebuildReason,
        proposed: &Portfolio,
        exposures: &[f64],
    ) -> Result<()> {
        let model = self.refit_for_commit()?;
        let (fresh, drift) = if matches!(reason, RebuildReason::NonFiniteCandidate) {
            let drift = self.reconcile()?;
            let fresh = Cache::from_batch(&model, exposures, self.config.mean, proposed.revision)?;
            (fresh, drift)
        } else {
            let candidate = staged.cache.as_ref().unwrap_or(&self.cache);
            self.check_drift(candidate, &model, exposures, proposed)?
        };
        staged.cache = Some(fresh);
        staged.model = Some(model);
        staged.rebuild = Some(Rebuild { reason, drift });
        Ok(())
    }

    fn commit_cache(&mut self, staged: StagedCache, next: Next) -> Applied {
        if let Some(model) = staged.model {
            self.model = model;
            self.covariance_rolled = false;
        }
        if let Some(cache) = staged.cache {
            self.cache = cache;
        }
        self.advance(next);
        Applied {
            rebuild: staged.rebuild,
        }
    }

    pub fn reconcile(&self) -> Result<Drift> {
        self.check_cache()?;
        let model = self.refit()?;
        let (_, drift) = self.check_drift(&self.cache, &model, &self.exposures, &self.portfolio)?;
        Ok(drift)
    }

    pub fn rebuild(&mut self) -> Result<Rebuild> {
        self.check_cache()?;
        let model = self.refit_for_commit()?;
        let (fresh, drift) =
            self.check_drift(&self.cache, &model, &self.exposures, &self.portfolio)?;
        self.model = model;
        self.covariance_rolled = false;
        self.cache = fresh;
        Ok(Rebuild {
            reason: RebuildReason::Manual,
            drift,
        })
    }

    fn observe(&mut self, event_date: &Date, date: &Date, values: &[f64]) -> Result<Applied> {
        self.check_cache()?;
        if date > event_date || date <= self.observed_end() {
            return Err(Error::input(format!(
                "observation {date} must postdate current history and be known on {event_date}"
            )));
        }
        validate_observation(values, self.universe.len())?;
        let next = self.next()?;
        let mut market = self.market.clone();
        market.pop_front();
        market.push_back(Arc::new(Observation {
            date: date.clone(),
            returns: values.to_vec(),
        }));

        let mut rebuild = None;
        let mut update = None;
        if self.config.model_update == ModelUpdate::Rolling {
            let revision = self.next_model_revision()?;
            let rows = window_rows(&market);
            let candidate = self.rolling_candidate(&rows, values, revision);
            let (mut cache, model) = match candidate {
                Ok(Some(candidate)) => candidate,
                prior => {
                    let reason = match prior {
                        Ok(None) => RebuildReason::NegativeDiagonal,
                        Err(err) if err.code == 4 => RebuildReason::NonFiniteCandidate,
                        Err(err) => return Err(err),
                        Ok(Some(_)) => unreachable!(),
                    };
                    // A candidate with an invalid scatter or nonfinite arithmetic has no
                    // comparable risk. Verify the last valid revision before the full fit.
                    rebuild = Some(Rebuild {
                        reason,
                        drift: self.reconcile()?,
                    });
                    let model = Model::fit(&rows, self.config.representation, revision)?;
                    let cache = Cache::from_batch(
                        &model,
                        &self.exposures,
                        self.config.mean,
                        next.portfolio_revision,
                    )?;
                    (cache, model)
                }
            };
            let mut model = Arc::new(model);
            if rebuild.is_none() && (next.scheduled || cache.variance < 0.0) {
                let reason = if cache.variance < 0.0 {
                    RebuildReason::NegativeVariance
                } else {
                    RebuildReason::Cadence
                };
                let batch = Arc::new(Model::fit(&rows, self.config.representation, revision)?);
                let (fresh, drift) =
                    self.check_drift(&cache, &batch, &self.exposures, &self.portfolio)?;
                cache = fresh;
                model = batch;
                rebuild = Some(Rebuild { reason, drift });
            }
            update = Some((
                model,
                cache,
                self.config.representation == Representation::Dense && rebuild.is_none(),
            ));
        } else if next.scheduled {
            let batch = self.refit_for_commit()?;
            let (cache, drift) =
                self.check_drift(&self.cache, &batch, &self.exposures, &self.portfolio)?;
            update = Some((batch, cache, false));
            rebuild = Some(Rebuild {
                reason: RebuildReason::Cadence,
                drift,
            });
        }

        if let Some((model, cache, covariance_rolled)) = update {
            self.model = model;
            self.covariance_rolled = covariance_rolled;
            self.cache = cache;
            if self.config.model_update == ModelUpdate::Rolling {
                self.fitted = market.clone();
            }
        }
        self.market = market;
        self.advance(next);
        Ok(Applied { rebuild })
    }

    fn rolling_candidate(
        &self,
        rows: &[Vec<f64>],
        values: &[f64],
        revision: u64,
    ) -> Result<Option<(Cache, Model)>> {
        let (model, gradient) = match self.config.representation {
            Representation::Dense => {
                let gradient = self.cache.gradient(&self.model)?;
                let Some((model, gradient)) =
                    self.model
                        .roll_dense(rows, revision, &self.exposures, &gradient)?
                else {
                    return Ok(None);
                };
                (model, Some(gradient))
            }
            Representation::Data => (Model::fit(rows, Representation::Data, revision)?, None),
        };
        let cache = self.cache.roll(
            &self.model,
            &model,
            values,
            &self.exposures,
            self.config.mean,
            gradient,
        )?;
        Ok(Some((cache, model)))
    }

    fn refresh(&mut self) -> Result<Applied> {
        let next = self.next()?;
        let drift = self.reconcile()?;
        let model = Arc::new(fit(
            &self.market,
            self.config.representation,
            self.next_model_revision()?,
        )?);
        let cache = Cache::from_batch(
            &model,
            &self.exposures,
            self.config.mean,
            next.portfolio_revision,
        )?;
        self.model = model;
        self.covariance_rolled = false;
        self.cache = cache;
        self.fitted = self.market.clone();
        self.advance(next);
        Ok(Applied {
            rebuild: Some(Rebuild {
                reason: RebuildReason::ModelRefresh,
                drift,
            }),
        })
    }

    fn check_drift(
        &self,
        cache: &Cache,
        batch_model: &Model,
        exposures: &[f64],
        portfolio: &Portfolio,
    ) -> Result<(Cache, Drift)> {
        let fresh =
            Cache::from_batch(batch_model, exposures, self.config.mean, portfolio.revision)?;
        let actual_gradient = cache.gradient(batch_model)?;
        let fresh_gradient = fresh.gradient(batch_model)?;
        let drift = reconcile::compare(
            cache,
            &fresh,
            batch_model,
            exposures,
            portfolio,
            &actual_gradient,
            &fresh_gradient,
        )?;
        Ok((fresh, drift))
    }

    fn check_cache(&self) -> Result<()> {
        if self.cache.portfolio_revision != self.portfolio.revision
            || self.cache.model_revision != self.model.revision()
        {
            return Err(Error::numerical("risk cache revision mismatch"));
        }
        Ok(())
    }

    fn refit(&self) -> Result<Arc<Model>> {
        if self.covariance_rolled {
            Ok(Arc::new(fit(
                &self.fitted,
                self.config.representation,
                self.model.revision(),
            )?))
        } else {
            Ok(Arc::clone(&self.model))
        }
    }

    fn refit_for_commit(&self) -> Result<Arc<Model>> {
        if self.covariance_rolled {
            Ok(Arc::new(fit(
                &self.fitted,
                self.config.representation,
                self.next_model_revision()?,
            )?))
        } else {
            Ok(Arc::clone(&self.model))
        }
    }

    fn next_model_revision(&self) -> Result<u64> {
        self.model
            .revision()
            .checked_add(1)
            .ok_or_else(|| Error::numerical("model revision overflow"))
    }

    fn next(&self) -> Result<Next> {
        let accepted = self
            .accepted
            .checked_add(1)
            .ok_or_else(|| Error::numerical("accepted event count overflow"))?;
        let portfolio_revision = self
            .portfolio
            .revision
            .checked_add(1)
            .ok_or_else(|| Error::numerical("portfolio revision overflow"))?;
        Ok(Next {
            accepted,
            portfolio_revision,
            scheduled: self.config.rebuild_every != 0
                && accepted.is_multiple_of(self.config.rebuild_every),
        })
    }

    fn advance(&mut self, next: Next) {
        self.accepted = next.accepted;
        self.portfolio.revision = next.portfolio_revision;
        self.cache.portfolio_revision = next.portfolio_revision;
        self.cache.model_revision = self.model.revision();
    }
}

struct StagedCache {
    cache: Option<Cache>,
    reason: Option<RebuildReason>,
    model: Option<Arc<Model>>,
    rebuild: Option<Rebuild>,
}

impl StagedCache {
    fn new(candidate: Result<Option<Cache>>, next: &Next) -> Result<Self> {
        let (cache, reason) = match candidate {
            Ok(cache) => {
                let reason = if cache.as_ref().is_some_and(|cache| cache.variance < 0.0) {
                    Some(RebuildReason::NegativeVariance)
                } else {
                    next.scheduled.then_some(RebuildReason::Cadence)
                };
                (cache, reason)
            }
            Err(err) if err.code == 4 => (None, Some(RebuildReason::NonFiniteCandidate)),
            Err(err) => return Err(err),
        };
        Ok(Self {
            cache,
            reason,
            model: None,
            rebuild: None,
        })
    }
}

struct Next {
    accepted: usize,
    portfolio_revision: u64,
    scheduled: bool,
}

fn delta_erases_exposure(old: f64, new: f64) -> bool {
    // A rounded delta identical to a full close cannot carry a nonzero new exposure.
    new != 0.0 && new - old == -old
}

fn validate_observation(values: &[f64], assets: usize) -> Result<()> {
    if values.len() != assets
        || values
            .iter()
            .any(|value| !value.is_finite() || *value < -1.0)
    {
        return Err(Error::input(
            "return observation must have one finite return of at least -1 per asset",
        ));
    }
    Ok(())
}

fn window_rows(window: &Window) -> Vec<Vec<f64>> {
    window.iter().map(|row| row.returns.clone()).collect()
}

fn fit(window: &Window, representation: Representation, revision: u64) -> Result<Model> {
    Model::fit(&window_rows(window), representation, revision)
}

#[cfg(test)]
mod tests;
