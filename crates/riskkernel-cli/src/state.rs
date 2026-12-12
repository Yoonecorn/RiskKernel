use super::*;
use riskkernel_core::{Action, Event};
use riskkernel_data::{event_reader_from, read_observations_from, read_trades_from};
use riskkernel_incremental::{Config, Drift, Engine, ModelUpdate};

#[derive(Args)]
pub(super) struct WhatIf {
    #[command(flatten)]
    fit: FitArgs,
    #[arg(long, value_enum, default_value = "gaussian")]
    method: Method,
}

#[derive(Clone, Copy, ValueEnum)]
enum Update {
    Static,
    Rolling,
}

#[derive(Clone, Copy, ValueEnum, PartialEq, Eq)]
enum Invalid {
    Abort,
    Skip,
}

#[derive(Clone, Copy, ValueEnum, PartialEq, Eq)]
pub(super) enum OutputMode {
    Summary,
    Jsonl,
}

pub(super) enum Mode {
    Replay(OutputMode),
    Reconcile,
}

#[derive(Args)]
pub(super) struct ReplayArgs {
    #[command(flatten)]
    fit: FitArgs,
    #[arg(long, value_enum, default_value = "gaussian")]
    method: Method,
    #[arg(long, value_enum, default_value = "static")]
    model_update: Update,
    /// Accepted changes between rebuilds, or 0 to disable scheduled rebuilds.
    #[arg(long, default_value_t = 10_000)]
    rebuild_every: usize,
    /// Accepted events between checkpoints, or 0 for the final checkpoint only.
    #[arg(long)]
    verify_every: Option<usize>,
    #[arg(long, value_enum, default_value = "abort")]
    on_invalid_event: Invalid,
}

#[derive(Args)]
pub(super) struct Replay {
    #[command(flatten)]
    pub(super) common: ReplayArgs,
    #[arg(long, value_enum, default_value = "summary")]
    pub(super) output_mode: OutputMode,
}

#[derive(Args)]
pub(super) struct Reconcile {
    #[command(flatten)]
    pub(super) common: ReplayArgs,
}

fn state_fit(args: &FitArgs, history: &History) -> Result<Fit> {
    let window = args.window.unwrap_or(history.rows.len());
    let auto = if history.instruments.len() >= window {
        Representation::Data
    } else {
        Representation::Dense
    };
    args.resolve(history.rows.len(), auto)
}

fn fit_engine(
    portfolio: Portfolio,
    history: History,
    fit: &Fit,
    model_update: ModelUpdate,
    rebuild_every: usize,
) -> Result<Engine> {
    Engine::new(
        portfolio,
        history.instruments,
        history.dates,
        history.rows,
        Config {
            window: fit.window,
            representation: fit.representation,
            mean: fit.mean,
            model_update,
            rebuild_every,
        },
    )
}

fn warn_nav(engine: &Engine, notes: &mut Notes) {
    if engine.portfolio().nav() <= 0.0 {
        notes.warnings.push(Warning::new(
            "non_positive_nav",
            "NAV-normalized measures are undefined at nonpositive NAV",
        ));
    }
}

fn result(
    engine: &Engine,
    universe: &[String],
    fit: &Fit,
    method: Method,
    notes: &mut Notes,
) -> Result<Value> {
    warn_nav(engine, notes);
    let exposures = exposure(engine.portfolio(), &mut notes.reasons)?;
    let risk = risk(
        engine.portfolio(),
        universe,
        &engine.moments()?,
        fit,
        method,
        Contributions::All,
        notes,
    )?;
    Ok(json!({"exposure": exposures, "risk": risk}))
}

fn delta(before: &Value, after: &Value) -> Result<Value> {
    match (before, after) {
        (Value::Number(a), Value::Number(b)) => Ok(json!(Error::finite(
            b.as_f64().unwrap() - a.as_f64().unwrap(),
            "what-if delta",
        )?)),
        (Value::Object(a), Value::Object(b)) => Ok(Value::Object(
            b.iter()
                .filter_map(|(key, value)| {
                    a.get(key).map(|old| Ok((key.clone(), delta(old, value)?)))
                })
                .collect::<Result<_>>()?,
        )),
        (Value::Array(a), Value::Array(b)) => Ok(Value::Array(
            a.iter()
                .zip(b)
                .map(|(a, b)| delta(a, b))
                .collect::<Result<_>>()?,
        )),
        _ => Ok(Value::Null),
    }
}

fn describe(engine: &Engine, inputs: &[Value], fit: &Fit, method: Method) -> Value {
    let mut info = metadata(engine.portfolio(), inputs);
    model_metadata(
        &mut info,
        fit,
        engine.history_end(),
        engine.model().revision(),
        Some(method.name()),
    );
    info["observed_end"] = json!(engine.observed_end());
    info
}

pub(super) fn what_if(
    files: &Files,
    portfolio: Portfolio,
    history: History,
    mut inputs: Vec<Value>,
    mut notes: Notes,
    args: &WhatIf,
) -> Result<Value> {
    let start = Instant::now();
    let path = files.resolve(&files.trades, "trades.csv");
    let mut input = files.input(&path)?;
    let trades = read_trades_from(&mut input)?;
    inputs.push(json!(input.provenance()));
    let fit = state_fit(&args.fit, &history)?;
    let universe = history.instruments.clone();
    let engine = fit_engine(portfolio, history, &fit, ModelUpdate::Static, 0)?;
    let cloned = Instant::now();
    let mut scenario = engine.clone();
    let clone_ms = milliseconds(cloned);
    for (index, trade) in trades.iter().enumerate() {
        scenario
            .apply_mutation(trade)
            .map_err(|err| Error::new(err.code, format!("what-if trade {}: {err}", index + 1)))?;
    }
    let mut before_notes = Notes::default();
    let before = result(&engine, &universe, &fit, args.method, &mut before_notes)?;
    let mut after_notes = Notes::default();
    let after = result(&scenario, &universe, &fit, args.method, &mut after_notes)?;
    for (key, value) in before_notes.reasons {
        notes
            .reasons
            .insert(key.replacen("results", "results.before", 1), value);
    }
    for (key, value) in after_notes.reasons {
        notes
            .reasons
            .insert(key.replacen("results", "results.after", 1), value);
    }
    notes.warnings.extend(before_notes.warnings);
    notes.warnings.extend(after_notes.warnings);
    let results = json!({"before": before, "after": after, "delta": delta(&before, &after)?,
        "after_nav": scenario.portfolio().nav(), "after_portfolio_revision": scenario.portfolio().revision,
        "trades": trades.len()});
    let info = describe(&engine, &inputs, &fit, args.method);
    Ok(envelope(
        "what-if",
        info,
        results,
        notes.warnings,
        notes.reasons,
        (!files.no_diagnostics)
            .then(|| json!({"timings_ms":{"total": milliseconds(start), "clone": clone_ms}})),
    ))
}

#[derive(Default)]
struct Counters {
    accepted: usize,
    rejected: usize,
    rebuilds: usize,
    checks: usize,
    maxima: Drift,
    rebuild_reasons: BTreeMap<String, usize>,
    rejection_sample: Vec<Value>,
    gap_count: usize,
    nonpositive_count: usize,
}

impl Counters {
    fn reconcile(&mut self, engine: &Engine) -> Result<()> {
        self.maxima.merge(&engine.reconcile()?);
        self.checks += 1;
        Ok(())
    }
}

fn compact_risk(engine: &Engine, fit: &Fit, method: Method) -> Result<Value> {
    let state = engine.summary()?;
    let volatility = state.variance.sqrt();
    let tails = match method {
        Method::Gaussian => fit.levels.iter().zip(&fit.gaussian).map(|(level, coefficients)| {
            Ok(json!({"confidence": level.label, "risk": coefficients.risk(state.mean, volatility)?}))
        }).collect::<Result<Vec<_>>>()?,
        Method::Historical => empirical(engine.losses()?, &fit.levels, fit.thin_threshold)?
            .iter().zip(&fit.levels).map(|(tail, level)| json!({"confidence": level.label, "risk": tail})).collect(),
    };
    Ok(
        json!({"loss_mean": state.mean, "variance": state.variance, "volatility": volatility, "tail": tails}),
    )
}

fn jsonl(writer: &mut dyn Write, value: &Value) -> Result<()> {
    serde_json::to_writer(&mut *writer, value).map_err(|err| Error::io(err.to_string()))?;
    writer
        .write_all(b"\n")
        .map_err(|err| Error::io(err.to_string()))
}

struct ReplayRun<'a> {
    engine: Engine,
    fit: &'a Fit,
    args: &'a ReplayArgs,
    verify_every: usize,
    counters: Counters,
}

impl ReplayRun<'_> {
    fn run(
        &mut self,
        events: impl Iterator<Item = Result<Event>>,
        mut stream: Option<&mut dyn Write>,
    ) -> Result<()> {
        for row in events {
            let mut sequence = None;
            let mut gap_warning = None;
            let applied = row.and_then(|event| {
                sequence = Some(event.sequence);
                if let Action::Observation { date, .. } = &event.action {
                    let previous = self.engine.observed_end();
                    let weekdays = date.weekdays_since(previous);
                    if weekdays > 5 {
                        gap_warning = Some(Warning::new(
                            "history_gap",
                            format!("{weekdays} weekdays from {previous} to {date}"),
                        ));
                    }
                }
                self.engine.apply(&event)
            });
            match applied {
                Ok(applied) => {
                    self.counters.accepted += 1;
                    self.counters.gap_count += usize::from(gap_warning.is_some());
                    let nonpositive = self.engine.portfolio().nav() <= 0.0;
                    self.counters.nonpositive_count += usize::from(nonpositive);
                    if let Some(rebuild) = &applied.rebuild {
                        self.counters.rebuilds += 1;
                        let reason = serde_json::to_value(rebuild.reason)
                            .map_err(|err| Error::numerical(err.to_string()))?;
                        *self
                            .counters
                            .rebuild_reasons
                            .entry(reason.as_str().unwrap_or("other").into())
                            .or_default() += 1;
                        self.counters.maxima.merge(&rebuild.drift);
                    }
                    if self.verify_every > 0
                        && self.counters.accepted.is_multiple_of(self.verify_every)
                    {
                        self.counters.reconcile(&self.engine)?;
                    }
                    if let Some(writer) = stream.as_deref_mut() {
                        let risk = compact_risk(&self.engine, self.fit, self.args.method)?;
                        let mut event_warnings: Vec<_> = gap_warning.into_iter().collect();
                        if nonpositive {
                            event_warnings.push(Warning::new(
                                "non_positive_nav",
                                "NAV is nonpositive after this event",
                            ));
                        }
                        jsonl(
                            writer,
                            &json!({
                                "schema_version": "1", "status": "committed", "sequence": sequence,
                                "date": self.engine.portfolio().as_of, "nav": self.engine.portfolio().nav(),
                                "portfolio_revision": self.engine.portfolio().revision,
                                "model_revision": self.engine.model().revision(), "risk": risk, "rebuild": applied.rebuild, "warnings": event_warnings,
                            }),
                        )?;
                    }
                }
                Err(err)
                    if err.recoverable_event && self.args.on_invalid_event == Invalid::Skip =>
                {
                    self.counters.rejected += 1;
                    let rejection = json!({"schema_version":"1", "status": "rejected", "sequence": sequence, "error": err.message});
                    if let Some(writer) = stream.as_deref_mut() {
                        jsonl(writer, &rejection)?;
                    }
                    if self.counters.rejection_sample.len() < 100 {
                        self.counters.rejection_sample.push(rejection);
                    }
                }
                Err(err) => return Err(err),
            }
        }
        if self.verify_every == 0
            || self.counters.accepted == 0
            || !self.counters.accepted.is_multiple_of(self.verify_every)
        {
            self.counters.reconcile(&self.engine)?;
        }
        Ok(())
    }

    fn report(
        &self,
        command: &str,
        universe: &[String],
        inputs: &[Value],
        mut notes: Notes,
    ) -> Result<Value> {
        notes
            .warnings
            .retain(|warning| warning.code != "stale_model");
        let lag = self.engine.portfolio().as_of.ordinal() - self.engine.history_end().ordinal();
        if lag > 0 {
            notes.warnings.push(Warning::new(
                "stale_model",
                format!("fitted history ends {lag} calendar days before the final portfolio date"),
            ));
        }
        if self.counters.gap_count > 0 {
            notes.warnings.push(Warning::new(
                "history_gap",
                format!(
                    "{} accepted observations followed a gap above five weekdays",
                    self.counters.gap_count
                ),
            ));
        }
        let summary = result(
            &self.engine,
            universe,
            self.fit,
            self.args.method,
            &mut notes,
        )?;
        let counters = &self.counters;
        let results = json!({
            "status": "complete", "accepted": counters.accepted, "rejected": counters.rejected,
            "last_committed_sequence": self.engine.last_sequence(),
            "checkpoint_count": counters.checks, "rebuilds": counters.rebuilds,
            "rebuild_reasons": counters.rebuild_reasons, "max_drift": counters.maxima,
            "rejection_sample": counters.rejection_sample, "final": summary,
            "non_positive_nav_events": counters.nonpositive_count, "history_gap_events": counters.gap_count,
        });
        Ok(envelope(
            command,
            describe(&self.engine, inputs, self.fit, self.args.method),
            results,
            notes.warnings,
            notes.reasons,
            None,
        ))
    }
}

pub(super) fn replay(
    files: &Files,
    portfolio: Portfolio,
    history: History,
    inputs: Vec<Value>,
    notes: Notes,
    args: &ReplayArgs,
    mode: Mode,
) -> Result<Option<Value>> {
    let fit = state_fit(&args.fit, &history)?;
    let universe = history.instruments.clone();
    let events_path = files.resolve(&files.events, "events.csv");
    let observations_path = files.resolve(&files.observations, "observations.csv");
    let mut inputs = inputs;
    let mut events_input = files.input(&events_path)?;
    let events_index = inputs.len();
    let observations_exist = observations_path
        .try_exists()
        .map_err(|err| Error::io(err.to_string()))?;
    let observations = if observations_exist || files.observations.is_some() {
        let mut input = files.input(&observations_path)?;
        let values = read_observations_from(&mut input, &universe)?;
        inputs.push(json!(input.provenance()));
        values
    } else {
        BTreeMap::new()
    };
    let config = match args.model_update {
        Update::Static => ModelUpdate::Static,
        Update::Rolling => ModelUpdate::Rolling,
    };
    let engine = fit_engine(portfolio, history, &fit, config, args.rebuild_every)?;
    let reconcile = matches!(mode, Mode::Reconcile);
    let mut runner = ReplayRun {
        engine,
        fit: &fit,
        args,
        verify_every: args
            .verify_every
            .unwrap_or(if reconcile { 1000 } else { 0 }),
        counters: Counters::default(),
    };
    let command = if reconcile { "reconcile" } else { "replay" };
    if !matches!(mode, Mode::Replay(OutputMode::Jsonl)) {
        let events = event_reader_from(&mut events_input, observations)?;
        runner
            .run(events, None)
            .map_err(|err| interrupted(&runner.engine, err))?;
        inputs.insert(events_index, json!(events_input.provenance()));
        return runner.report(command, &universe, &inputs, notes).map(Some);
    }
    if matches!(files.format, Format::Text) {
        return Err(Error::new(2, "JSONL replay requires --format json"));
    }
    let stream = |writer: &mut dyn Write| -> Result<()> {
        let events = event_reader_from(&mut events_input, observations)?;
        runner
            .run(events, Some(writer))
            .map_err(|err| interrupted(&runner.engine, err))?;
        inputs.insert(events_index, json!(events_input.provenance()));
        let value = runner.report(command, &universe, &inputs, notes)?;
        let summary = json!({"status": "complete", "summary": value});
        jsonl(writer, &summary)
    };
    if let Some(path) = &files.output {
        if !files.force
            && path
                .try_exists()
                .map_err(|err| Error::io(err.to_string()))?
        {
            return Err(Error::io(format!("{}: output exists", path.display())));
        }
        let mut temporary = temporary_output(path)?;
        let outcome = {
            let mut writer = BufWriter::new(temporary.as_file_mut());
            let output = stream(&mut writer);
            writer.flush().map_err(|err| Error::io(err.to_string()))?;
            output
        };
        if temporary
            .as_file()
            .metadata()
            .map_err(|err| Error::io(err.to_string()))?
            .len()
            > 0
        {
            persist_output(temporary, path, files.force)?;
        }
        outcome?;
    } else {
        let mut writer = BufWriter::new(io::stdout().lock());
        let outcome = stream(&mut writer);
        writer.flush().map_err(|err| Error::io(err.to_string()))?;
        outcome?;
    }
    Ok(None)
}

fn interrupted(engine: &Engine, err: Error) -> Error {
    let sequence = engine
        .last_sequence()
        .map_or_else(|| "none".into(), |value| value.to_string());
    Error::new(
        err.code,
        format!("{err}; last committed sequence {sequence}"),
    )
}
