use super::*;
use riskkernel_simulation::{Config, Distribution, Engine, run, run_accelerate};

mod memory;

#[derive(ValueEnum, Clone, Copy)]
enum DistributionArg {
    Gaussian,
    StudentT,
}

#[derive(ValueEnum, Clone, Copy)]
enum EngineArg {
    Scalar,
    Asset,
}

#[derive(ValueEnum, Clone, Copy)]
enum BackendArg {
    Auto,
    Portable,
    Accelerate,
}

#[derive(Args)]
pub(super) struct Simulate {
    #[command(flatten)]
    fit: FitArgs,
    #[arg(long, value_enum, default_value = "gaussian")]
    model: DistributionArg,
    #[arg(long, default_value_t = 5.0)]
    df: f64,
    #[arg(long, value_enum, default_value = "scalar")]
    engine: EngineArg,
    #[arg(long, value_enum, default_value = "auto")]
    backend: BackendArg,
    #[arg(long, default_value_t = 100_000)]
    scenarios: usize,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    #[arg(long, default_value_t = 1024)]
    batch_size: usize,
    #[arg(long, default_value_t = 1)]
    threads: usize,
    #[arg(long, default_value_t = 8192)]
    memory_budget_mib: usize,
    /// Write raw little-endian binary64 losses, ordered by scenario index.
    #[arg(long)]
    export_losses: Option<PathBuf>,
}

pub(super) fn execute(
    files: &Files,
    portfolio: Portfolio,
    history: History,
    inputs: Vec<Value>,
    mut notes: Notes,
    args: &Simulate,
    load: f64,
) -> Result<()> {
    if let (Some(output), Some(losses)) = (&files.output, &args.export_losses)
        && same_destination(output, losses)?
    {
        return Err(Error::input(
            "result and loss export must have distinct paths",
        ));
    }
    if let Some(path) = &args.export_losses {
        for input in &inputs {
            if same_destination(Path::new(input["path"].as_str().unwrap()), path)? {
                return Err(Error::input("loss export cannot overwrite an input"));
            }
        }
    }
    for path in [&files.output, &args.export_losses].into_iter().flatten() {
        if !files.force
            && path
                .try_exists()
                .map_err(|err| Error::io(err.to_string()))?
        {
            return Err(Error::io(format!(
                "{}: output exists; use --force to replace it",
                path.display()
            )));
        }
    }
    let fit = args.fit.resolve(history.rows.len(), Representation::Data)?;
    let config = Config {
        engine: match args.engine {
            EngineArg::Scalar => Engine::Scalar,
            EngineArg::Asset => Engine::Asset,
        },
        distribution: match args.model {
            DistributionArg::Gaussian => Distribution::Gaussian,
            DistributionArg::StudentT => Distribution::StudentT { df: args.df },
        },
        seed: args.seed,
        scenarios: args.scenarios,
        batch_size: args.batch_size,
        threads: args.threads,
        memory_budget_mib: args.memory_budget_mib,
    };
    if matches!(args.engine, EngineArg::Asset) && fit.representation != Representation::Data {
        return Err(Error::input(
            "asset simulation requires the data-matrix representation",
        ));
    }
    let accelerated = match args.backend {
        BackendArg::Portable => false,
        BackendArg::Accelerate => {
            if !matches!(args.engine, EngineArg::Asset) || !cfg!(feature = "accelerate") {
                return Err(Error::input(
                    "Accelerate requires the asset engine and an Accelerate-enabled build",
                ));
            }
            true
        }
        BackendArg::Auto => matches!(args.engine, EngineArg::Asset) && cfg!(feature = "accelerate"),
    };
    let logical_memory_bytes =
        memory::preflight(&history, &fit, &config, args.export_losses.is_some())?;
    let fit_start = Instant::now();
    let model = Model::fit(
        &history.rows[history.rows.len() - fit.window..],
        fit.representation,
        1,
    )?;
    let end = history.dates.last().unwrap().clone();
    let exposures = portfolio.universe_exposures(&history.instruments)?;
    drop(history);
    let fit_time = milliseconds(fit_start);
    let calc = Instant::now();

    outputs::simulate(files, args.export_losses.as_deref(), |export| {
        let simulate = if accelerated { run_accelerate } else { run };
        let result = simulate(
            &model,
            &exposures,
            fit.mean,
            &fit.levels,
            fit.thin_threshold,
            &config,
            export,
        )?;
        let simulated_tail = result
            .tails
            .iter()
            .zip(&fit.levels)
            .enumerate()
            .map(|(index, (tail, level))| {
                if tail.thin_tail {
                    notes.warnings.push(Warning::new(
                        "thin_tail",
                        format!(
                            "confidence {} leaves {:.6} nominal tail observations",
                            level.label, tail.nominal_tail_mass
                        ),
                    ));
                }
                let nav = portfolio.nav();
                let cash_only = portfolio.exposure().gross == 0.0;
                let mut value = json!(tail);
                value["confidence"] = json!(level.label);
                value["var_nav_fraction"] = json!(if cash_only {
                    None
                } else {
                    relative(tail.tail.var, nav)?
                });
                value["es_nav_fraction"] = json!(if cash_only {
                    None
                } else {
                    relative(tail.tail.es, nav)?
                });
                if cash_only {
                    notes.reasons.insert(
                        format!("results.tail.{index}.var_nav_fraction"),
                        "cash_only",
                    );
                    notes
                        .reasons
                        .insert(format!("results.tail.{index}.es_nav_fraction"), "cash_only");
                }
                Ok(value)
            })
            .collect::<Result<Vec<_>>>()?;
        let method = match args.model {
            DistributionArg::Gaussian => "gaussian",
            DistributionArg::StudentT => "student-t",
        };
        let engine = match args.engine {
            EngineArg::Scalar => "scalar",
            EngineArg::Asset => "asset",
        };
        let mut info = metadata(&portfolio, &inputs);
        model_metadata(&mut info, &fit, &end, 1, Some(method));
        info["rng"] = json!(result.rng);
        info["seed"] = json!(args.seed);
        info["scenarios"] = json!(args.scenarios);
        info["engine"] = json!(engine);
        info["backend"] = json!(if accelerated {
            "accelerate"
        } else {
            "portable"
        });
        info["degrees_of_freedom"] =
            json!(matches!(args.model, DistributionArg::StudentT).then_some(args.df));
        if matches!(args.model, DistributionArg::StudentT) && args.df <= 4.0 {
            notes.warnings.push(Warning::new(
                "student_t_no_fourth_moment",
                "Student-t fourth moment requires degrees of freedom above four",
            ));
        }
        let results = json!({
            "loss_mean": result.mean, "variance": result.variance,
            "volatility": result.variance.sqrt(), "minimum_loss": result.minimum, "maximum_loss": result.maximum,
            "tail": simulated_tail, "logical_memory_bytes": logical_memory_bytes,
        });
        Ok(envelope("simulate", info, results, notes.warnings, notes.reasons,
        (!files.no_diagnostics).then(|| json!({"timings_ms": {"load": load, "fit": fit_time, "compute": milliseconds(calc)}}))))
    })
}

pub(super) fn same_destination(first: &Path, second: &Path) -> Result<bool> {
    if first == second {
        return Ok(true);
    }
    fn absolute(path: &Path) -> io::Result<PathBuf> {
        if let Ok(resolved) = path.canonicalize() {
            return Ok(resolved);
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        Ok(parent
            .canonicalize()?
            .join(path.file_name().unwrap_or_default()))
    }
    if absolute(first).map_err(|err| Error::io(err.to_string()))?
        == absolute(second).map_err(|err| Error::io(err.to_string()))?
    {
        return Ok(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        let identity = |path: &Path| match std::fs::metadata(path) {
            Ok(info) => Ok(Some((info.dev(), info.ino()))),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(Error::io(format!("{}: {err}", path.display()))),
        };
        let first = identity(first)?;
        Ok(first.is_some() && first == identity(second)?)
    }
    #[cfg(not(unix))]
    Ok(false)
}
