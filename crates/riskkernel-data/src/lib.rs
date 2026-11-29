#![forbid(unsafe_code)]

mod strict_csv;

use strict_csv::StrictCsv;

use riskkernel_core::{Action, Date, Error, Event, Holding, Mutation, Portfolio, Result};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{DeserializeOwned, MapAccess, Visitor, value::MapAccessDeserializer},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    fs::File,
    io::{self, BufRead, BufReader},
    marker::PhantomData,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Serialize)]
pub struct Warning {
    pub code: &'static str,
    pub message: String,
}

impl Warning {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct History {
    pub instruments: Vec<String>,
    pub dates: Vec<Date>,
    pub rows: Vec<Vec<f64>>,
    pub warnings: Vec<Warning>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PortfolioInput {
    schema_version: String,
    base_currency: String,
    as_of: String,
    nav: f64,
    cash: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HoldingInput {
    instrument_id: String,
    quantity: f64,
    mark_price: f64,
    ticker: Option<String>,
    sector: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScenarioInput {
    schema_version: String,
    name: String,
    shocks: Vec<JsonObject<ShockInput>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShockInput {
    instrument_id: String,
    price_return: f64,
}

// Derived struct deserializers also accept positional sequences. Require JSON
// objects while retaining the fields' duplicate and unknown key checks.
struct JsonObject<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for JsonObject<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = JsonObject<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(
                self,
                map: M,
            ) -> std::result::Result<Self::Value, M::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(JsonObject)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(PhantomData))
    }
}

pub struct StressScenario {
    pub name: String,
    pub shocks: BTreeMap<String, f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema_version: String,
    return_convention: String,
    source: String,
    as_of: String,
    #[serde(default, rename = "adjustment_policy")]
    _adjustment_policy: Option<String>,
    #[serde(default, rename = "calendar")]
    _calendar: Option<String>,
}

fn open(path: &Path) -> Result<File> {
    File::open(path).map_err(|err| Error::io(format!("{}: {err}", path.display())))
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    serde_json::from_reader(open(path)?)
        .map_err(|err| Error::input(format!("{}: {err}", path.display())))
}

fn csv_error(path: &Path, err: csv::Error) -> Error {
    let message = format!("{}: {err}", path.display());
    match err.kind() {
        csv::ErrorKind::Io(err) if err.kind() == io::ErrorKind::InvalidData => {
            Error::invalid_file(message)
        }
        csv::ErrorKind::Io(_) => Error::io(message),
        _ => Error::input(message),
    }
}

fn csv_reader(
    path: &Path,
    required: &[&str],
    optional: &[&str],
) -> Result<csv::Reader<StrictCsv<BufReader<File>>>> {
    let mut input = BufReader::new(open(path)?);
    if input
        .fill_buf()
        .map_err(|err| Error::io(format!("{}: {err}", path.display())))?
        .starts_with(b"\xef\xbb\xbf")
    {
        input.consume(3);
    }
    let mut reader = csv::ReaderBuilder::new().from_reader(StrictCsv::new(input));
    let headers = reader.headers().map_err(|err| csv_error(path, err))?;
    let mut seen = BTreeSet::new();
    for header in headers {
        if !seen.insert(header) || !(required.contains(&header) || optional.contains(&header)) {
            return Err(Error::input(format!(
                "{}: unknown or duplicate header {header:?}",
                path.display()
            )));
        }
    }
    for name in required {
        if !seen.contains(name) {
            return Err(Error::input(format!(
                "{}: missing header {name:?}",
                path.display()
            )));
        }
    }
    Ok(reader)
}

pub fn read_portfolio(portfolio: &Path, holdings: &Path) -> Result<Portfolio> {
    let spec: PortfolioInput = read_json(portfolio)?;
    if spec.schema_version != "1" || spec.base_currency != "USD" {
        return Err(Error::input(
            "portfolio requires schema_version \"1\" and currency USD",
        ));
    }
    let mut reader = csv_reader(
        holdings,
        &["instrument_id", "quantity", "mark_price"],
        &["ticker", "sector"],
    )?;
    let positions = reader
        .deserialize::<HoldingInput>()
        .map(|row| {
            let row = row.map_err(|err| csv_error(holdings, err))?;
            Ok(Holding {
                id: row.instrument_id,
                ticker: row.ticker,
                sector: row.sector,
                quantity: row.quantity,
                mark: row.mark_price,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Portfolio::new(Date::parse(&spec.as_of)?, spec.nav, spec.cash, positions)
}

pub fn read_stress_scenario(path: &Path) -> Result<StressScenario> {
    let bytes =
        std::fs::read(path).map_err(|err| Error::io(format!("{}: {err}", path.display())))?;
    let JsonObject(spec): JsonObject<ScenarioInput> = serde_json::from_slice(&bytes)
        .map_err(|err| Error::input(format!("{}: {err}", path.display())))?;
    let invalid = |message: &str| Error::input(format!("{}: {message}", path.display()));
    if spec.schema_version != "1" {
        return Err(invalid("scenario requires schema_version \"1\""));
    }
    if spec.name.trim().is_empty() || spec.shocks.is_empty() {
        return Err(invalid(
            "scenario requires a nonblank name and at least one shock",
        ));
    }
    let mut shocks = BTreeMap::new();
    for JsonObject(row) in spec.shocks {
        if !row.price_return.is_finite() || row.price_return < -1.0 {
            return Err(invalid(&format!(
                "price_return for {:?} must be finite and at least -1",
                row.instrument_id
            )));
        }
        if shocks
            .insert(row.instrument_id.clone(), row.price_return)
            .is_some()
        {
            return Err(invalid(&format!(
                "duplicate shock for instrument {:?}",
                row.instrument_id
            )));
        }
    }
    Ok(StressScenario {
        name: spec.name,
        shocks,
    })
}

fn aligned(path: &Path, prices: bool) -> Result<History> {
    let column = if prices { "adjusted_price" } else { "return" };
    let mut reader = csv_reader(path, &["date", "instrument_id", column], &[])?;
    let mut header_indices = [0; 3];
    for (index, header) in reader
        .headers()
        .map_err(|err| csv_error(path, err))?
        .iter()
        .enumerate()
    {
        let field = match header {
            "date" => 0,
            "instrument_id" => 1,
            _ => 2,
        };
        header_indices[field] = index;
    }
    let [date_index, id_index, value_index] = header_indices;
    let mut by_date: BTreeMap<Date, BTreeMap<String, f64>> = BTreeMap::new();
    let mut universe = BTreeSet::new();
    for result in reader.records() {
        let record = result.map_err(|err| csv_error(path, err))?;
        let date = Date::parse(&record[date_index])?;
        let id = &record[id_index];
        let value = record[value_index].parse::<f64>().map_err(|_| {
            Error::input(format!("{}: {date} {id}: invalid {column}", path.display()))
        })?;
        if id.trim().is_empty()
            || !value.is_finite()
            || (prices && value <= 0.0)
            || (!prices && value < -1.0)
        {
            return Err(Error::input(format!(
                "{}: {date} {id:?}: invalid instrument or {column}",
                path.display()
            )));
        }
        universe.insert(id.to_owned());
        if by_date
            .entry(date.clone())
            .or_default()
            .insert(id.to_owned(), value)
            .is_some()
        {
            return Err(Error::input(format!(
                "{}: duplicate {date}, {id}",
                path.display()
            )));
        }
    }
    let instruments: Vec<_> = universe.into_iter().collect();
    let mut dates = Vec::with_capacity(by_date.len());
    let mut rows = Vec::with_capacity(by_date.len());
    let mut warnings = Vec::new();
    for (date, values) in by_date {
        if values.len() != instruments.len() {
            let missing = instruments
                .iter()
                .find(|id| !values.contains_key(*id))
                .unwrap();
            return Err(Error::input(format!(
                "{}: {date} missing instrument {missing}",
                path.display()
            )));
        }
        if let Some(previous) = dates.last() {
            let gap = date.weekdays_since(previous);
            if gap > 5 {
                warnings.push(Warning::new(
                    "history_gap",
                    format!("{gap} weekdays from {previous} to {date}"),
                ));
            }
        }
        dates.push(date);
        rows.push(values.into_values().collect::<Vec<_>>());
    }
    if prices && !rows.is_empty() {
        for index in (1..rows.len()).rev() {
            let (before, after) = rows.split_at_mut(index);
            for (value, previous) in after[0].iter_mut().zip(&before[index - 1]) {
                *value = Error::finite(*value / previous - 1.0, "price-derived return")?;
            }
        }
        dates.remove(0);
        rows.remove(0);
    }
    Ok(History {
        instruments,
        dates,
        rows,
        warnings,
    })
}

pub fn read_history(
    path: &Path,
    prices: bool,
    manifest: &Path,
    portfolio: &Portfolio,
) -> Result<History> {
    let spec: Manifest = read_json(manifest)?;
    let manifest_date = Date::parse(&spec.as_of)?;
    if spec.schema_version != "1"
        || spec.return_convention != "simple"
        || spec.source.trim().is_empty()
    {
        return Err(Error::input(
            "market manifest requires schema_version \"1\", simple returns and a source",
        ));
    }
    let mut history = aligned(path, prices)?;
    if history.rows.len() < 2 {
        return Err(Error::numerical(
            "sample covariance needs at least two observations",
        ));
    }
    let end = history.dates.last().unwrap();
    if *end != manifest_date {
        return Err(Error::input(format!(
            "manifest date {manifest_date} differs from history end {end}"
        )));
    }
    match end.cmp(&portfolio.as_of) {
        std::cmp::Ordering::Greater => {
            return Err(Error::input(format!(
                "history ends after portfolio date at {end}"
            )));
        }
        std::cmp::Ordering::Less => history.warnings.push(Warning::new(
            "stale_model",
            format!(
                "history ends {} calendar days before portfolio date",
                portfolio.as_of.ordinal() - end.ordinal()
            ),
        )),
        std::cmp::Ordering::Equal => {}
    }
    portfolio.universe_exposures(&history.instruments)?;
    Ok(history)
}

pub fn read_observations(path: &Path, universe: &[String]) -> Result<BTreeMap<Date, Vec<f64>>> {
    let history = aligned(path, false)?;
    if history.instruments != universe {
        return Err(Error::input(
            "observation instruments differ from the fitted universe",
        ));
    }
    Ok(history.dates.into_iter().zip(history.rows).collect())
}

#[derive(Deserialize)]
struct TradeRow {
    sequence: u64,
    instrument_id: String,
    delta_quantity: f64,
    execution_price: f64,
    fee: Option<f64>,
}

pub fn read_trades(path: &Path) -> Result<Vec<Mutation>> {
    let mut reader = csv_reader(
        path,
        &[
            "sequence",
            "instrument_id",
            "delta_quantity",
            "execution_price",
        ],
        &["fee"],
    )?;
    let mut last = None;
    reader
        .deserialize::<TradeRow>()
        .map(|res| {
            let row = res.map_err(|err| csv_error(path, err))?;
            if last.is_some_and(|previous| row.sequence <= previous) {
                return Err(Error::input(format!(
                    "trade sequence {} is out of order",
                    row.sequence
                )));
            }
            last = Some(row.sequence);
            Ok(Mutation::Trade {
                id: row.instrument_id,
                quantity: row.delta_quantity,
                execution: row.execution_price,
                fee: row.fee.unwrap_or(0.0),
            })
        })
        .collect()
}

const EVENT_HEADERS: [&str; 10] = [
    "sequence",
    "date",
    "event_type",
    "instrument_id",
    "delta_quantity",
    "execution_price",
    "fee",
    "mark_price",
    "cash_amount",
    "observation_date",
];

#[derive(Deserialize)]
struct EventRow {
    sequence: u64,
    date: String,
    event_type: String,
    instrument_id: Option<String>,
    delta_quantity: Option<f64>,
    execution_price: Option<f64>,
    fee: Option<f64>,
    mark_price: Option<f64>,
    cash_amount: Option<f64>,
    observation_date: Option<String>,
}

impl EventRow {
    fn parse(self, observations: &BTreeMap<Date, Vec<f64>>) -> Result<Event> {
        let invalid = || {
            Error::input(format!(
                "sequence {}: missing or unexpected payload for {}",
                self.sequence, self.event_type
            ))
        };
        let expected = match self.event_type.as_str() {
            "trade" => [true, true, true, self.fee.is_some(), false, false, false],
            "mark" => [true, false, false, false, true, false, false],
            "cash_flow" => [false, false, false, false, false, true, false],
            "return_observation" => [false, false, false, false, false, false, true],
            "model_refresh" => [false; 7],
            _ => {
                return Err(Error::input(format!(
                    "sequence {}: unknown event type {}",
                    self.sequence, self.event_type
                )));
            }
        };
        let present = [
            self.instrument_id.is_some(),
            self.delta_quantity.is_some(),
            self.execution_price.is_some(),
            self.fee.is_some(),
            self.mark_price.is_some(),
            self.cash_amount.is_some(),
            self.observation_date.is_some(),
        ];
        if present != expected {
            return Err(invalid());
        }
        let action = match self.event_type.as_str() {
            "trade" => Action::Portfolio(Mutation::Trade {
                id: self.instrument_id.unwrap(),
                quantity: self.delta_quantity.unwrap(),
                execution: self.execution_price.unwrap(),
                fee: self.fee.unwrap_or(0.0),
            }),
            "mark" => Action::Portfolio(Mutation::Mark {
                id: self.instrument_id.unwrap(),
                price: self.mark_price.unwrap(),
            }),
            "cash_flow" => Action::Portfolio(Mutation::CashFlow(self.cash_amount.unwrap())),
            "return_observation" => {
                let date = Date::parse(&self.observation_date.unwrap())?;
                let values = observations.get(&date).cloned().ok_or_else(|| {
                    Error::input(format!(
                        "sequence {}: observation {date} not found",
                        self.sequence
                    ))
                })?;
                Action::Observation { date, values }
            }
            _ => Action::Refresh,
        };
        Ok(Event {
            sequence: self.sequence,
            date: Date::parse(&self.date)?,
            action,
        })
    }
}

pub fn event_reader(
    path: PathBuf,
    observations: BTreeMap<Date, Vec<f64>>,
) -> Result<impl Iterator<Item = Result<Event>>> {
    let reader = csv_reader(&path, &EVENT_HEADERS, &[])?;
    Ok(reader.into_deserialize::<EventRow>().map(move |row| {
        row.map_err(|err| csv_error(&path, err))?
            .parse(&observations)
    }))
}
