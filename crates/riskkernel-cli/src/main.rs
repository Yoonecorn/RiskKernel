#![forbid(unsafe_code)]

mod outputs;
mod scenarios;
mod state;
mod stress;

use clap::{Args, Parser, Subcommand, ValueEnum};
use riskkernel_core::{Error, Portfolio, Result};
use riskkernel_data::{History, Warning, read_history, read_portfolio};
use riskkernel_models::{
    Confidence, GaussianCoefficients, Mean, Model, Moments, Representation, contributions,
    empirical,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Instant,
};

#[derive(Parser)]
#[command(
    version,
    about = "One-day USD portfolio risk for linear equities and ETFs"
)]
struct Cli {
    #[command(flatten)]
    files: Files,
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct Files {
    #[arg(long, global = true, default_value = ".")]
    case: PathBuf,
    #[arg(long, global = true)]
    portfolio: Option<PathBuf>,
    #[arg(long, global = true)]
    holdings: Option<PathBuf>,
    #[arg(long, global = true, conflicts_with = "prices")]
    returns: Option<PathBuf>,
    #[arg(long, global = true, conflicts_with = "returns")]
    prices: Option<PathBuf>,
    #[arg(long, global = true)]
    market_manifest: Option<PathBuf>,
    #[arg(long, global = true)]
    events: Option<PathBuf>,
    #[arg(long, global = true)]
    observations: Option<PathBuf>,
    #[arg(long, global = true)]
    trades: Option<PathBuf>,
    #[arg(long, global = true)]
    output: Option<PathBuf>,
    #[arg(long, global = true)]
    force: bool,
    #[arg(long, value_enum, global = true, default_value = "json")]
    format: Format,
    #[arg(long, global = true)]
    no_diagnostics: bool,
    #[arg(long, global = true)]
    hash_inputs: bool,
}

#[derive(ValueEnum, Clone, Copy)]
enum Format {
    Json,
    Text,
}

#[derive(ValueEnum, Clone, Copy)]
enum Covariance {
    Dense,
    Data,
    Auto,
}

#[derive(ValueEnum, Clone, Copy)]
enum Location {
    Estimated,
    Zero,
}

#[derive(ValueEnum, Clone, Copy)]
enum Method {
    Gaussian,
    Historical,
}

impl Method {
    fn name(self) -> &'static str {
        match self {
            Self::Gaussian => "gaussian",
            Self::Historical => "historical",
        }
    }
}

#[derive(ValueEnum, Clone, Copy)]
enum Contributions {
    All,
    None,
}

#[derive(Args)]
struct FitArgs {
    #[arg(long)]
    window: Option<usize>,
    #[arg(long, value_enum, default_value = "estimated")]
    mean: Location,
    #[arg(long = "confidence", default_value = "0.99")]
    levels: Vec<String>,
    #[arg(long, default_value_t = 252.0)]
    annualization: f64,
    #[arg(long, value_enum, default_value = "auto")]
    representation: Covariance,
    #[arg(long, default_value_t = 20.0)]
    thin_tail_threshold: f64,
}

struct Fit {
    window: usize,
    mean: Mean,
    levels: Vec<Confidence>,
    gaussian: Vec<GaussianCoefficients>,
    annualization: f64,
    representation: Representation,
    thin_threshold: f64,
}

impl FitArgs {
    fn resolve(&self, observations: usize, auto: Representation) -> Result<Fit> {
        let window = self.window.unwrap_or(observations);
        if !(2..=observations).contains(&window) {
            return Err(Error::numerical(format!(
                "model window must be between 2 and {observations}"
            )));
        }
        riskkernel_core::positive(self.annualization, "annualization factor")?;
        if !self.thin_tail_threshold.is_finite() || self.thin_tail_threshold < 0.0 {
            return Err(Error::input(
                "thin-tail threshold must be finite and nonnegative",
            ));
        }
        let levels = self
            .levels
            .iter()
            .map(|s| Confidence::cli(s))
            .collect::<Result<Vec<_>>>()?;
        let gaussian = levels.iter().map(GaussianCoefficients::new).collect();
        Ok(Fit {
            window,
            mean: match self.mean {
                Location::Estimated => Mean::Estimated,
                Location::Zero => Mean::Zero,
            },
            levels,
            gaussian,
            annualization: self.annualization,
            representation: match self.representation {
                Covariance::Dense => Representation::Dense,
                Covariance::Auto => auto,
                Covariance::Data => Representation::Data,
            },
            thin_threshold: self.thin_tail_threshold,
        })
    }
}

#[derive(Subcommand)]
enum Command {
    /// Validate portfolio, market history and model prerequisites.
    Validate {
        #[command(flatten)]
        fit: FitArgs,
    },
    /// Report signed portfolio exposures without market-history files.
    Exposure,
    /// Report position P&L for an explicit price-return scenario.
    Stress {
        #[arg(long)]
        scenario: PathBuf,
    },
    /// Simulate one-day losses with a scalar or asset-level engine.
    Simulate(scenarios::Simulate),
    /// Evaluate a transactional sequence of trades against the fitted model.
    WhatIf(state::WhatIf),
    /// Apply an ordered stream of state and model changes.
    Replay(state::Replay),
    /// Compare incremental and independent batch results at checkpoints.
    Reconcile(state::Reconcile),
    /// Report volatility and one-day Gaussian or historical tail loss.
    Risk {
        #[command(flatten)]
        fit: FitArgs,
        #[arg(long, value_enum, default_value = "gaussian")]
        method: Method,
        #[arg(long, value_enum, default_value = "all")]
        contributions: Contributions,
    },
}

impl Files {
    fn resolve(&self, path: &Option<PathBuf>, canonical: &str) -> PathBuf {
        path.clone().unwrap_or_else(|| self.case.join(canonical))
    }

    fn holdings(&self) -> PathBuf {
        self.resolve(&self.holdings, "holdings.csv")
    }

    fn portfolio(&self) -> PathBuf {
        self.resolve(&self.portfolio, "portfolio.json")
    }

    fn history(&self) -> Result<(PathBuf, bool)> {
        if let Some(path) = &self.returns {
            return Ok((path.clone(), false));
        }
        if let Some(path) = &self.prices {
            return Ok((path.clone(), true));
        }
        let returns = self.case.join("returns.csv");
        let prices = self.case.join("prices.csv");
        match (returns.try_exists(), prices.try_exists()) {
            (Ok(true), Ok(true)) => Err(Error::input(
                "case has returns.csv and prices.csv; select one explicitly",
            )),
            (Ok(false), Ok(true)) => Ok((prices, true)),
            (Ok(_), Ok(_)) => Ok((returns, false)),
            (Err(err), _) | (_, Err(err)) => Err(Error::io(err.to_string())),
        }
    }

    fn provenance(&self, path: &Path) -> Result<Value> {
        if let Some(output) = &self.output
            && scenarios::same_destination(path, output)?
        {
            return Err(Error::input(format!(
                "output cannot overwrite input {}",
                path.display()
            )));
        }
        let mut file =
            File::open(path).map_err(|err| Error::io(format!("{}: {err}", path.display())))?;
        let bytes = file
            .metadata()
            .map_err(|err| Error::io(err.to_string()))?
            .len();
        let mut item = json!({"path": path, "bytes": bytes});
        if self.hash_inputs {
            let mut hasher = Sha256::new();
            io::copy(&mut file, &mut hasher).map_err(|err| Error::io(err.to_string()))?;
            item["sha256"] = json!(format!("{:x}", hasher.finalize()));
        }
        Ok(item)
    }
}

fn relative(number: f64, nav: f64) -> Result<Option<f64>> {
    (nav > 0.0)
        .then(|| Error::finite(number / nav, "NAV-normalized value"))
        .transpose()
}

fn exposure(portfolio: &Portfolio, reasons: &mut BTreeMap<String, &'static str>) -> Result<Value> {
    let nav = portfolio.nav();
    let total = portfolio.exposure();
    let fraction = |e: riskkernel_core::Exposure| (nav > 0.0).then(|| e.fraction(nav)).transpose();
    if nav <= 0.0 {
        reasons.insert("results.nav_fractions".into(), "non_positive_nav");
    }
    if total.gross == 0.0 {
        reasons.insert("results.concentration".into(), "zero_gross_exposure");
    }
    let positions = portfolio
        .holdings()
        .iter()
        .map(|row| {
            let dollars = row.quantity * row.mark;
            Ok(json!({
                "instrument_id": row.id, "ticker": row.ticker, "sector": row.sector,
                "quantity": row.quantity, "mark_price": row.mark, "dollars": dollars,
                "nav_fraction": relative(dollars, nav)?,
            }))
        })
        .collect::<Result<Vec<_>>>()?;
    let sectors = portfolio
        .sector_exposure()?
        .into_iter()
        .map(|(sector, value)| {
            Ok((
                sector,
                json!({"dollars": value, "nav_fractions": fraction(value)?}),
            ))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    let concentration = (total.gross > 0.0).then(|| {
        riskkernel_core::Sum::of(
            portfolio
                .holdings()
                .iter()
                .map(|row| (row.quantity * row.mark / total.gross).powi(2)),
        )
    });
    Ok(json!({
        "dollars": total, "nav_fractions": fraction(total)?,
        "positions": positions, "sectors": sectors, "concentration": concentration,
        "cash": portfolio.cash(), "cash_inferred": portfolio.cash_inferred,
    }))
}

#[derive(Default)]
struct Notes {
    warnings: Vec<Warning>,
    reasons: BTreeMap<String, &'static str>,
}

fn risk(
    portfolio: &Portfolio,
    universe: &[String],
    moments: &Moments,
    fit: &Fit,
    method: Method,
    report_contributions: Contributions,
    notes: &mut Notes,
) -> Result<Value> {
    let Notes { warnings, reasons } = notes;
    let nav = portfolio.nav();
    let volatility = moments.variance.sqrt();
    let annualized = Error::finite(
        volatility * fit.annualization.sqrt(),
        "annualized dollar volatility",
    )?;
    let cash_only = portfolio.exposure().gross == 0.0;
    let normalized = |value| {
        if cash_only {
            Ok(None)
        } else {
            relative(value, nav)
        }
    };
    if nav <= 0.0 || cash_only {
        let why = if nav <= 0.0 {
            "non_positive_nav"
        } else {
            "cash_only"
        };
        reasons.insert("results.nav_volatility".into(), why);
        reasons.insert("results.annualized_nav_volatility".into(), why);
        for index in 0..fit.levels.len() {
            reasons.insert(format!("results.tail.{index}.var_nav_fraction"), why);
            reasons.insert(format!("results.tail.{index}.es_nav_fraction"), why);
        }
    }
    let tails = match method {
        Method::Gaussian => fit.levels.iter().zip(&fit.gaussian).map(|(level, coefficients)| {
            let tail = coefficients.risk(moments.mean, volatility)?;
            Ok(json!({
                "confidence": level.label, "var": tail.var, "es": tail.es,
                "var_nav_fraction": normalized(tail.var)?, "es_nav_fraction": normalized(tail.es)?,
            }))
        }).collect::<Result<Vec<_>>>()?,
        Method::Historical => empirical(&moments.losses, &fit.levels, fit.thin_threshold)?
            .into_iter().zip(&fit.levels).map(|(tail, level)| {
                if tail.thin_tail {
                    warnings.push(Warning::new("thin_tail", format!("confidence {} leaves {:.6} nominal tail observations", level.label, tail.nominal_tail_mass)));
                }
                let mut result = json!(tail);
                result["confidence"] = json!(level.label);
                result["var_nav_fraction"] = json!(normalized(tail.tail.var)?);
                result["es_nav_fraction"] = json!(normalized(tail.tail.es)?);
                Ok(result)
            }).collect::<Result<Vec<_>>>()?,
    };
    let rows = match report_contributions {
        Contributions::All => {
            let out = contributions(&portfolio.universe_exposures(universe)?, moments, nav)?;
            if out.is_none() {
                reasons.insert("results.contributions".into(), "zero_volatility");
            }
            out.map(|out| universe.iter().zip(out).collect::<BTreeMap<_, _>>())
        }
        Contributions::None => {
            reasons.insert("results.contributions".into(), "not_requested");
            None
        }
    };
    Ok(json!({
        "loss_mean": moments.mean, "variance": moments.variance, "volatility": volatility,
        "nav_volatility": normalized(volatility)?, "annualized_volatility": annualized,
        "annualized_nav_volatility": normalized(annualized)?, "tail": tails, "contributions": rows,
    }))
}

fn metadata(portfolio: &Portfolio, inputs: &[Value]) -> Value {
    json!({
        "portfolio_as_of": portfolio.as_of, "model_revision": null, "history_end": null,
        "portfolio_revision": portfolio.revision, "currency": "USD", "nav": portfolio.nav(),
        "horizon_days": 1, "observations": null, "confidence": [], "method": null,
        "estimator": null, "mean": null, "quantile_convention": null, "representation": null, "rng": null,
        "inputs": inputs, "build": {
            "version": env!("CARGO_PKG_VERSION"),
            "git_commit": option_env!("RISK_KERNEL_COMMIT").unwrap_or("development"),
            "profile": env!("RISK_KERNEL_PROFILE"),
        },
    })
}

fn model_metadata(
    metadata: &mut Value,
    fit: &Fit,
    history_end: &riskkernel_core::Date,
    revision: u64,
    method: Option<&str>,
) {
    metadata["model_revision"] = json!(revision);
    metadata["history_end"] = json!(history_end);
    metadata["observations"] = json!(fit.window);
    metadata["confidence"] = json!(
        fit.levels
            .iter()
            .map(|level| &level.label)
            .collect::<Vec<_>>()
    );
    metadata["annualization"] = json!(fit.annualization);
    metadata["method"] = json!(method);
    metadata["estimator"] = json!("sample_covariance_ddof1");
    metadata["mean"] = json!(fit.mean);
    metadata["quantile_convention"] = json!("left_inverse_ecdf+integrated_es");
    metadata["representation"] = json!(fit.representation);
}

fn envelope(
    command: &str,
    metadata: Value,
    results: Value,
    warnings: Vec<Warning>,
    reasons: BTreeMap<String, &'static str>,
    diagnostics: Option<Value>,
) -> Value {
    let mut value = json!({
        "schema_version": "1", "command": command, "metadata": metadata, "results": results,
        "null_reasons": reasons, "warnings": warnings,
    });
    if let Some(diagnostics) = diagnostics {
        value["diagnostics"] = diagnostics;
    }
    value
}

fn milliseconds(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn load_market(files: &Files, portfolio: &Portfolio, inputs: &mut Vec<Value>) -> Result<History> {
    let (history, prices) = files.history()?;
    let manifest = files.resolve(&files.market_manifest, "market_manifest.json");
    let data = read_history(&history, prices, &manifest, portfolio)?;
    inputs.push(files.provenance(&manifest)?);
    inputs.push(files.provenance(&history)?);
    Ok(data)
}

fn execute(cli: &Cli) -> Result<Option<Value>> {
    let start = Instant::now();
    let files = &cli.files;
    let holdings_path = files.holdings();
    let portfolio_path = files.portfolio();
    let portfolio = read_portfolio(&portfolio_path, &holdings_path)?;
    let mut inputs = vec![
        files.provenance(&portfolio_path)?,
        files.provenance(&holdings_path)?,
    ];
    if let Command::Stress { scenario } = &cli.command {
        return stress::execute(files, &portfolio, inputs, scenario, start).map(Some);
    }
    let mut reasons = BTreeMap::new();
    if matches!(cli.command, Command::Exposure) {
        let load = milliseconds(start);
        let calc = Instant::now();
        let results = exposure(&portfolio, &mut reasons)?;
        return Ok(Some(envelope(
            "exposure",
            metadata(&portfolio, &inputs),
            results,
            Vec::new(),
            reasons,
            (!files.no_diagnostics)
                .then(|| json!({"timings_ms": {"load": load, "compute": milliseconds(calc)}})),
        )));
    }
    let mut history = load_market(files, &portfolio, &mut inputs)?;
    let mut notes = Notes {
        warnings: std::mem::take(&mut history.warnings),
        reasons,
    };
    let load = milliseconds(start);
    let fit_start = Instant::now();
    let (args, method, report) = match &cli.command {
        Command::Validate { fit } => (fit, None, Contributions::None),
        Command::Risk {
            fit,
            method,
            contributions,
        } => (fit, Some(*method), *contributions),
        Command::Simulate(args) => {
            scenarios::execute(files, portfolio, history, inputs, notes, args, load)?;
            return Ok(None);
        }
        Command::WhatIf(args) => {
            return state::what_if(files, portfolio, history, inputs, notes, args).map(Some);
        }
        Command::Replay(args) => {
            return state::replay(
                files,
                portfolio,
                history,
                inputs,
                notes,
                &args.common,
                state::Mode::Replay(args.output_mode),
            );
        }
        Command::Reconcile(args) => {
            return state::replay(
                files,
                portfolio,
                history,
                inputs,
                notes,
                &args.common,
                state::Mode::Reconcile,
            );
        }
        Command::Exposure | Command::Stress { .. } => unreachable!(),
    };
    let fit = args.resolve(history.rows.len(), Representation::Data)?;
    let model = Model::fit(
        &history.rows[history.rows.len() - fit.window..],
        fit.representation,
        1,
    )?;
    let fit_time = milliseconds(fit_start);
    let calc = Instant::now();
    let mut info = metadata(&portfolio, &inputs);
    model_metadata(
        &mut info,
        &fit,
        history.dates.last().unwrap(),
        model.revision(),
        method.map(Method::name),
    );
    let (command, results) = if let Some(method) = method {
        let moments = model.moments(
            &portfolio.universe_exposures(&history.instruments)?,
            fit.mean,
        )?;
        (
            "risk",
            risk(
                &portfolio,
                &history.instruments,
                &moments,
                &fit,
                method,
                report,
                &mut notes,
            )?,
        )
    } else {
        (
            "validate",
            json!({"valid": true, "assets": model.assets(), "cash_inferred": portfolio.cash_inferred}),
        )
    };
    Ok(Some(envelope(command, info, results, notes.warnings, notes.reasons,
        (!files.no_diagnostics).then(|| json!({"timings_ms": {"load": load, "fit": fit_time, "compute": milliseconds(calc)}})))))
}

fn render(format: Format, value: &Value) -> Result<Vec<u8>> {
    let bytes = match format {
        Format::Json => {
            serde_json::to_vec_pretty(value).map_err(|err| Error::numerical(err.to_string()))?
        }
        Format::Text => format!(
            "RiskKernel {}\n{}",
            value["command"].as_str().unwrap_or("result"),
            value["results"]
        )
        .into_bytes(),
    };
    Ok(bytes)
}

fn write_rendered(writer: &mut dyn Write, bytes: &[u8]) -> io::Result<()> {
    writer.write_all(bytes)?;
    writer.write_all(b"\n")
}

fn emit(files: &Files, value: &Value) -> Result<()> {
    let bytes = render(files.format, value)?;
    write_atomic(files.output.as_deref(), files.force, |writer| {
        write_rendered(writer, &bytes)
    })
}

fn write_atomic(
    path: Option<&Path>,
    force: bool,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> Result<()> {
    if let Some(path) = path {
        let mut temporary = temporary_output(path)?;
        write(temporary.as_file_mut()).map_err(|err| Error::io(err.to_string()))?;
        persist_output(temporary, path, force)?;
    } else {
        let mut writer = BufWriter::new(io::stdout().lock());
        write(&mut writer)
            .and_then(|_| writer.flush())
            .map_err(|err| Error::io(err.to_string()))?;
    }
    Ok(())
}

fn output_parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn temporary_output(path: &Path) -> Result<tempfile::NamedTempFile> {
    tempfile::NamedTempFile::new_in(output_parent(path))
        .map_err(|err| Error::io(format!("{}: {err}", path.display())))
}

fn persist_output(temporary: tempfile::NamedTempFile, path: &Path, force: bool) -> Result<()> {
    temporary
        .as_file()
        .sync_all()
        .map_err(|err| Error::io(err.to_string()))?;
    let persisted = if force {
        temporary.persist(path)
    } else {
        temporary.persist_noclobber(path)
    };
    persisted.map_err(|err| Error::io(format!("{}: {err}", path.display())))?;
    Ok(())
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match execute(&cli).and_then(|value| {
        if let Some(value) = value {
            emit(&cli.files, &value)?;
        }
        Ok(())
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("riskkernel: {err}");
            if matches!(cli.files.format, Format::Json) {
                eprintln!(
                    "{}",
                    json!({"schema_version": "1", "error": {"exit_code": err.code, "message": err.message}})
                );
            }
            ExitCode::from(err.code)
        }
    }
}
