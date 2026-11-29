use super::{Config, Error, Fit, History, Result};
use riskkernel_core::Date;
use riskkernel_simulation::{LoadedHistoryBudget, estimate_memory_with_loaded_history};

fn dimensions_error() -> Error {
    Error::new(7, "simulation memory dimensions exceed representable sizes")
}

fn heap_bytes(history: &History) -> Result<usize> {
    fn slots<T>(values: &Vec<T>) -> Option<usize> {
        values.capacity().checked_mul(size_of::<T>())
    }

    // The loader keeps the allocation capacity even after removing the initial
    // price observation. Warnings have already moved into the result notes.
    [
        slots(&history.rows),
        slots(&history.dates),
        slots(&history.instruments),
    ]
    .into_iter()
    .chain(history.rows.iter().map(slots))
    .chain(
        history
            .dates
            .iter()
            .map(|date| Some(Date::heap_bytes(date))),
    )
    .chain(history.instruments.iter().map(|id| Some(id.capacity())))
    .try_fold(0usize, |total, payload| total.checked_add(payload?))
    .ok_or_else(dimensions_error)
}

pub(super) fn preflight(
    history: &History,
    fit: &Fit,
    config: &Config,
    export: bool,
) -> Result<usize> {
    let limit_bytes = config
        .memory_budget_mib
        .checked_mul(1 << 20)
        .ok_or_else(dimensions_error)?;
    preflight_bytes(history, fit, config, export, limit_bytes)
}

fn preflight_bytes(
    history: &History,
    fit: &Fit,
    config: &Config,
    export: bool,
    limit_bytes: usize,
) -> Result<usize> {
    estimate_memory_with_loaded_history(
        history.instruments.len(),
        fit.window,
        fit.representation,
        &fit.levels,
        config,
        export,
        LoadedHistoryBudget {
            history_bytes: heap_bytes(history)?,
            limit_bytes,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Command, Parser};
    use riskkernel_models::Representation;
    use riskkernel_simulation::{Distribution, Engine};

    fn history(observations: usize) -> History {
        let instruments = (0..500)
            .map(|i| format!("A{i:03}").into_boxed_str().into_string())
            .collect();
        let mut dates = Vec::with_capacity(observations + 1);
        let mut rows = Vec::with_capacity(observations + 1);
        for i in 0..=observations {
            dates.push(
                Date::parse(&format!(
                    "202{:01}-{:02}-{:02}",
                    i / 336,
                    i / 28 % 12 + 1,
                    i % 28 + 1
                ))
                .unwrap(),
            );
            rows.push(vec![0.0; 500]);
        }
        // Price input drops its first observation without shrinking the slot buffers.
        dates.remove(0);
        rows.remove(0);
        History {
            instruments,
            dates,
            rows,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn short_fit_accounts_for_entire_loaded_history_and_enforces_exact_limit() {
        let short = history(10);
        let long = history(600);
        let cli = Cli::try_parse_from(["riskkernel", "simulate", "--window", "10"]).unwrap();
        let Command::Simulate(args) = cli.command else {
            panic!("expected simulate command");
        };
        let fit = args
            .fit
            .resolve(long.rows.len(), Representation::Data)
            .unwrap();
        let config = Config {
            engine: Engine::Scalar,
            distribution: Distribution::StudentT { df: 5.0 },
            seed: 42,
            scenarios: 100,
            batch_size: 1024,
            threads: 1,
            memory_budget_mib: 1,
        };
        let extra_rows =
            590 * (size_of::<Vec<f64>>() + size_of::<Date>() + 10 + 500 * size_of::<f64>());
        let short_heap = heap_bytes(&short).unwrap();
        let long_heap = heap_bytes(&long).unwrap();
        assert_eq!(long_heap - short_heap, extra_rows);
        assert_eq!(long.dates.capacity(), 601);
        assert_eq!(long.rows.capacity(), 601);
        assert_eq!(
            long_heap,
            601 * (size_of::<Vec<f64>>() + size_of::<Date>())
                + 600 * (10 + 500 * size_of::<f64>())
                + 500 * (4 + size_of::<String>())
        );

        for export in [false, true] {
            let short_cost = preflight(&short, &fit, &config, export).unwrap();
            let long_cost = short_cost + extra_rows;
            assert_eq!(preflight(&long, &fit, &config, export).unwrap_err().code, 7);
            assert_eq!(
                preflight_bytes(&long, &fit, &config, export, long_cost).unwrap(),
                long_cost
            );
            let error = preflight_bytes(&long, &fit, &config, export, long_cost - 1).unwrap_err();
            assert_eq!(error.code, 7);
            assert_eq!(
                error.message,
                format!(
                    "simulation needs {long_cost} logical bytes, budget is {} bytes",
                    long_cost - 1
                )
            );
            eprintln!(
                "export={export}: exact {long_cost}, reject {}",
                long_cost - 1
            );
        }
    }
}
