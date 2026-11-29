use riskkernel_core::{Error, Result};
use riskkernel_models::{Confidence, Empirical, scores_sorted};
use std::{cmp::Reverse, collections::BinaryHeap};

#[derive(Clone, Copy, Debug)]
struct Loss(f64);

impl PartialEq for Loss {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Loss {}

impl PartialOrd for Loss {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Loss {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

pub(crate) struct TailHeap {
    capacity: usize,
    values: BinaryHeap<Reverse<Loss>>,
}

impl TailHeap {
    pub(crate) fn new(capacity: usize) -> Result<Self> {
        let mut values = BinaryHeap::new();
        values
            .try_reserve_exact(capacity)
            .map_err(|_| Error::new(7, "could not allocate exact tail heap"))?;
        Ok(Self { capacity, values })
    }

    pub(crate) fn push(&mut self, value: f64) {
        let item = Reverse(Loss(value));
        if self.values.len() < self.capacity {
            self.values.push(item);
        } else if let Some(mut smallest) = self.values.peek_mut()
            && item < *smallest
        {
            *smallest = item;
        }
    }

    pub(crate) fn merge(&mut self, tail: &mut Self) {
        for Reverse(loss) in tail.values.drain() {
            self.push(loss.0);
        }
    }

    pub(crate) fn into_scores(
        self,
        scenarios: usize,
        levels: &[Confidence],
        threshold: f64,
    ) -> Result<Vec<Empirical>> {
        let ordered = self.values.into_sorted_vec();
        let mut suffix = Vec::new();
        suffix
            .try_reserve_exact(ordered.len())
            .map_err(|_| Error::new(7, "could not allocate sorted exact tail"))?;
        suffix.extend(ordered.into_iter().rev().map(|Reverse(loss)| loss.0));
        scores_sorted(&suffix, scenarios, levels, threshold)
    }
}

pub(crate) fn capacity(scenarios: usize, levels: &[Confidence]) -> Result<usize> {
    if scenarios == 0 {
        return Err(Error::input("scenarios must be positive"));
    }
    levels
        .iter()
        .map(|level| (scenarios - level.rank(scenarios).es_index + 1).min(scenarios))
        .max()
        .ok_or_else(|| Error::input("simulation requires at least one confidence"))
}

/// Score the exact largest-loss suffix using bounded retention.
pub fn bounded_tail(
    losses: &[f64],
    levels: &[Confidence],
    threshold: f64,
) -> Result<Vec<Empirical>> {
    let mut heap = TailHeap::new(capacity(losses.len(), levels)?)?;
    for &loss in losses {
        heap.push(Error::finite(loss, "scenario loss")?);
    }
    heap.into_scores(losses.len(), levels, threshold)
}
