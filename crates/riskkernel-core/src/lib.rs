#![forbid(unsafe_code)]

use serde::Serialize;
use std::{collections::BTreeMap, fmt};

#[derive(Debug, Clone)]
pub struct Error {
    pub code: u8,
    pub message: String,
    pub recoverable_event: bool,
}

impl Error {
    pub fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            recoverable_event: code == 3,
        }
    }

    pub fn input(message: impl Into<String>) -> Self {
        Self::new(3, message)
    }

    pub fn invalid_file(message: impl Into<String>) -> Self {
        Self {
            recoverable_event: false,
            ..Self::input(message)
        }
    }

    pub fn numerical(message: impl Into<String>) -> Self {
        Self::new(4, message)
    }

    pub fn io(message: impl Into<String>) -> Self {
        Self::new(5, message)
    }

    pub fn finite(value: f64, name: &str) -> Result<f64> {
        if value.is_finite() {
            Ok(value)
        } else {
            Err(Self::numerical(format!("{name} overflowed")))
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}
impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sum {
    sum: f64,
    correction: f64,
}

impl Sum {
    pub fn add(&mut self, value: f64) {
        let next = self.sum + value;
        self.correction += if self.sum.abs() >= value.abs() {
            (self.sum - next) + value
        } else {
            (value - next) + self.sum
        };
        self.sum = next;
    }

    pub fn total(self) -> f64 {
        self.sum + self.correction
    }

    pub fn of(values: impl IntoIterator<Item = f64>) -> f64 {
        let mut sum = Self::default();
        for value in values {
            sum.add(value);
        }
        sum.total()
    }

    pub fn bits(self) -> [u64; 2] {
        [self.sum.to_bits(), self.correction.to_bits()]
    }
}

pub fn dot(xs: &[f64], ys: &[f64]) -> f64 {
    debug_assert_eq!(xs.len(), ys.len());
    Sum::of(xs.iter().zip(ys).map(|(x, y)| x * y))
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct Date(String);

impl Date {
    pub fn parse(value: &str) -> Result<Self> {
        let bytes = value.as_bytes();
        if bytes.len() != 10
            || bytes[4] != b'-'
            || bytes[7] != b'-'
            || bytes
                .iter()
                .enumerate()
                .any(|(i, b)| i != 4 && i != 7 && !b.is_ascii_digit())
        {
            return Err(Error::input(format!("invalid ISO date {value:?}")));
        }
        let (year, month, day) = Self::parts(value);
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let limit = match month {
            2 => 28 + i64::from(leap),
            4 | 6 | 9 | 11 => 30,
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            _ => 0,
        };
        if year == 0 || !(1..=limit).contains(&day) {
            return Err(Error::input(format!("invalid Gregorian date {value:?}")));
        }
        Ok(Self(value.into()))
    }

    /// Logical size of the owned ISO date string allocation.
    pub fn heap_bytes(&self) -> usize {
        self.0.capacity()
    }

    fn parts(value: &str) -> (i64, i64, i64) {
        (
            value[..4].parse().unwrap(),
            value[5..7].parse().unwrap(),
            value[8..].parse().unwrap(),
        )
    }

    pub fn ordinal(&self) -> i64 {
        let (year, month, day) = Self::parts(&self.0);
        let year = year - i64::from(month < 3);
        let shifted_month = if month >= 3 { month - 3 } else { month + 9 };
        365 * year + year / 4 - year / 100 + year / 400 + (153 * shifted_month + 2) / 5 + day - 1
    }

    pub fn weekdays_since(&self, earlier: &Self) -> i64 {
        let first = earlier.ordinal();
        let days = self.ordinal() - first;
        let mut weekdays = days / 7 * 5;
        let thursday = 719_468;
        for offset in 1..=days % 7 {
            let weekday = (first + offset - thursday + 3).rem_euclid(7);
            weekdays += i64::from(weekday < 5);
        }
        weekdays
    }
}

impl fmt::Display for Date {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

pub fn numeric(value: f64, name: &str) -> Result<f64> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(Error::input(format!("{name} must be finite")))
    }
}

pub fn positive(value: f64, name: &str) -> Result<f64> {
    if numeric(value, name)? > 0.0 {
        Ok(value)
    } else {
        Err(Error::input(format!("{name} must be positive")))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Holding {
    pub id: String,
    pub ticker: Option<String>,
    pub sector: Option<String>,
    pub quantity: f64,
    pub mark: f64,
}

#[derive(Clone, Copy, Debug, Serialize, Default, PartialEq)]
pub struct Exposure {
    pub long: f64,
    pub short: f64,
    pub gross: f64,
    pub net: f64,
}

impl Exposure {
    pub fn new(long: f64, short: f64) -> Result<Self> {
        Ok(Self {
            long: Error::finite(long, "long exposure")?,
            short: Error::finite(short, "short exposure")?,
            gross: Error::finite(long + short, "gross exposure")?,
            net: Error::finite(long - short, "net exposure")?,
        })
    }

    pub fn fraction(self, nav: f64) -> Result<Self> {
        Ok(Self {
            long: Error::finite(self.long / nav, "long NAV fraction")?,
            short: Error::finite(self.short / nav, "short NAV fraction")?,
            gross: Error::finite(self.gross / nav, "gross NAV fraction")?,
            net: Error::finite(self.net / nav, "net NAV fraction")?,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Mutation {
    Trade {
        id: String,
        quantity: f64,
        execution: f64,
        fee: f64,
    },
    Mark {
        id: String,
        price: f64,
    },
    CashFlow(f64),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Portfolio(Mutation),
    Observation { date: Date, values: Vec<f64> },
    Refresh,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub sequence: u64,
    pub date: Date,
    pub action: Action,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Portfolio {
    pub as_of: Date,
    pub revision: u64,
    pub cash_inferred: bool,
    holdings: Vec<Holding>,
    open_positions: usize,
    cash: Sum,
    long: Sum,
    short: Sum,
    net: Sum,
}

#[derive(Debug)]
pub struct Change {
    revision: u64,
    pub exposure: Option<(usize, f64)>,
    position: Option<(usize, f64, f64)>,
    open_positions: usize,
    cash: Sum,
    long: Sum,
    short: Sum,
    net: Sum,
}

impl Change {
    pub fn is_flat(&self) -> bool {
        self.open_positions == 0
    }
}

impl Portfolio {
    pub fn new(
        as_of: Date,
        nav: f64,
        cash: Option<f64>,
        mut holdings: Vec<Holding>,
    ) -> Result<Self> {
        positive(nav, "NAV")?;
        holdings.sort_by(|a, b| a.id.cmp(&b.id));
        let mut long = Sum::default();
        let mut short = Sum::default();
        let mut net = Sum::default();
        let mut open_positions = 0;
        for (i, row) in holdings.iter().enumerate() {
            if row.id.trim().is_empty() || (i > 0 && holdings[i - 1].id == row.id) {
                return Err(Error::input(format!(
                    "empty or duplicate instrument ID {:?}",
                    row.id
                )));
            }
            numeric(row.quantity, "quantity")?;
            positive(row.mark, "mark price")?;
            let x = Error::finite(row.quantity * row.mark, "dollar exposure")?;
            open_positions += usize::from(row.quantity != 0.0);
            long.add(x.max(0.0));
            short.add((-x).max(0.0));
            net.add(x);
        }
        let aggregates = exposure_totals(long, short, net)?;
        let cash_inferred = cash.is_none();
        let amount = match cash {
            Some(amount) => {
                numeric(amount, "cash")?;
                let expected = Error::finite(amount + aggregates.net, "computed NAV")?;
                let tolerance = 0.005_f64.max(1e-10 * amount.abs() + 1e-10 * aggregates.gross);
                if expected <= 0.0 || (nav - expected).abs() > tolerance {
                    return Err(Error::input(
                        "NAV check failed: NAV differs from positive cash + net exposure",
                    ));
                }
                amount
            }
            None => Error::finite(nav - aggregates.net, "inferred cash")?,
        };
        let mut cash = Sum::default();
        cash.add(amount);
        let portfolio = Self {
            as_of,
            revision: 0,
            cash_inferred,
            holdings,
            open_positions,
            cash,
            long,
            short,
            net,
        };
        positive(portfolio.nav(), "computed NAV")?;
        Ok(portfolio)
    }

    pub fn holdings(&self) -> &[Holding] {
        &self.holdings
    }

    pub fn is_flat(&self) -> bool {
        self.open_positions == 0
    }

    pub fn exposure(&self) -> Exposure {
        exposure_totals(self.long, self.short, self.net).expect("validated aggregate")
    }

    pub fn cash(&self) -> f64 {
        self.cash.total()
    }

    pub fn nav(&self) -> f64 {
        account_nav(self.cash, self.net)
    }

    pub fn universe_exposures(&self, universe: &[String]) -> Result<Vec<f64>> {
        let mut exposures = vec![0.0; universe.len()];
        for row in &self.holdings {
            let i = universe.binary_search(&row.id).map_err(|_| {
                Error::input(format!("holding {} absent from market universe", row.id))
            })?;
            exposures[i] = row.quantity * row.mark;
        }
        Ok(exposures)
    }

    pub fn position(&self, id: &str) -> Result<usize> {
        self.holdings
            .binary_search_by(|holding| holding.id.as_str().cmp(id))
            .map_err(|_| Error::input(format!("instrument {id:?} has no mark")))
    }

    pub fn prepare(&self, mutation: &Mutation) -> Result<Change> {
        let revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| Error::numerical("portfolio revision overflow"))?;
        let (position, cash_delta) = match mutation {
            Mutation::Trade {
                id,
                quantity,
                execution,
                fee,
            } => {
                if numeric(*quantity, "trade quantity")? == 0.0 || numeric(*fee, "fee")? < 0.0 {
                    return Err(Error::input(
                        "trade needs a nonzero quantity and nonnegative fee",
                    ));
                }
                positive(*execution, "execution price")?;
                let i = self.position(id)?;
                let row = &self.holdings[i];
                (
                    Some((i, row.quantity + quantity, row.mark)),
                    -quantity * execution - fee,
                )
            }
            Mutation::Mark { id, price } => {
                positive(*price, "mark price")?;
                let i = self.position(id)?;
                (Some((i, self.holdings[i].quantity, *price)), 0.0)
            }
            Mutation::CashFlow(amount) => {
                if numeric(*amount, "cash flow")? == 0.0 {
                    return Err(Error::input("cash flow must be nonzero"));
                }
                (None, *amount)
            }
        };
        let mut cash = self.cash;
        let mut long = self.long;
        let mut short = self.short;
        let mut net = self.net;
        let mut open_positions = self.open_positions;
        let exposure = if let Some((i, quantity, mark)) = position {
            let old = &self.holdings[i];
            let x_old = old.quantity * old.mark;
            let x = Error::finite(quantity * mark, "updated dollar exposure")?;
            open_positions =
                open_positions - usize::from(old.quantity != 0.0) + usize::from(quantity != 0.0);
            if open_positions == 0 {
                long = Sum::default();
                short = Sum::default();
                net = Sum::default();
            } else if x != x_old {
                // Rounding a delta before compensation can discard the smaller exposure.
                long.add(-x_old.max(0.0));
                long.add(x.max(0.0));
                short.add(-(-x_old).max(0.0));
                short.add((-x).max(0.0));
                net.add(-x_old);
                net.add(x);
            }
            Some((i, x))
        } else {
            None
        };
        cash.add(Error::finite(cash_delta, "cash delta")?);
        exposure_totals(long, short, net)?;
        Error::finite(cash.total(), "updated cash")?;
        Error::finite(account_nav(cash, net), "updated NAV")?;
        Ok(Change {
            revision,
            exposure,
            position,
            open_positions,
            cash,
            long,
            short,
            net,
        })
    }

    pub fn apply(&mut self, mutation: &Mutation) -> Result<()> {
        let change = self.prepare(mutation)?;
        self.commit(change);
        Ok(())
    }

    pub fn commit(&mut self, change: Change) {
        assert_eq!(self.revision.checked_add(1), Some(change.revision));
        if let Some((i, quantity, mark)) = change.position {
            self.holdings[i].quantity = quantity;
            self.holdings[i].mark = mark;
        }
        self.revision = change.revision;
        self.open_positions = change.open_positions;
        self.cash = change.cash;
        self.long = change.long;
        self.short = change.short;
        self.net = change.net;
    }

    pub fn ledger_bits(&self) -> [u64; 8] {
        let [cash, cash_correction] = self.cash.bits();
        let [long, long_correction] = self.long.bits();
        let [short, short_correction] = self.short.bits();
        let [net, net_correction] = self.net.bits();
        [
            cash,
            cash_correction,
            long,
            long_correction,
            short,
            short_correction,
            net,
            net_correction,
        ]
    }

    pub fn sector_exposure(&self) -> Result<BTreeMap<&str, Exposure>> {
        let mut totals = BTreeMap::<&str, (Sum, Sum, Sum)>::new();
        for row in &self.holdings {
            if let Some(sector) = row.sector.as_deref() {
                let (long, short, net) = totals.entry(sector).or_default();
                let x = row.quantity * row.mark;
                long.add(x.max(0.0));
                short.add((-x).max(0.0));
                net.add(x);
            }
        }
        totals
            .into_iter()
            .map(|(sector, (long, short, net))| Ok((sector, exposure_totals(long, short, net)?)))
            .collect()
    }
}

fn exposure_totals(long: Sum, short: Sum, net: Sum) -> Result<Exposure> {
    let totals = Exposure::new(long.total(), short.total())?;
    Ok(Exposure {
        net: Error::finite(net.total(), "net exposure")?,
        ..totals
    })
}

fn account_nav(cash: Sum, net: Sum) -> f64 {
    if (cash.sum + net.sum).is_finite() {
        Sum::of([cash.sum, net.sum, cash.correction, net.correction])
    } else {
        cash.total() + net.total()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_and_gap() {
        assert!(Date::parse("2026-02-29").is_err());
        assert!(Date::parse("2024-02-29").is_ok());
        let friday = Date::parse("2026-11-13").unwrap();
        assert_eq!(
            Date::parse("2026-11-16").unwrap().weekdays_since(&friday),
            1
        );
        assert_eq!(
            Date::parse("2026-11-23").unwrap().weekdays_since(&friday),
            6
        );
    }

    #[test]
    fn accounting_trade_mark_and_cash() {
        let date = Date::parse("2026-01-01").unwrap();
        let h = Holding {
            id: "a".into(),
            quantity: 5.0,
            mark: 10.0,
            ticker: None,
            sector: None,
        };
        let mut p = Portfolio::new(date, 100.0, Some(50.0), vec![h]).unwrap();
        p.apply(&Mutation::Trade {
            id: "a".into(),
            quantity: -7.0,
            execution: 9.0,
            fee: 2.0,
        })
        .unwrap();
        assert_eq!((p.cash(), p.nav(), p.exposure().short), (111.0, 91.0, 20.0));
        p.apply(&Mutation::Mark {
            id: "a".into(),
            price: 15.0,
        })
        .unwrap();
        assert_eq!(p.nav(), 81.0);
        p.apply(&Mutation::CashFlow(-100.0)).unwrap();
        assert_eq!(p.nav(), -19.0);
        let saved = p.clone();
        assert!(p.apply(&Mutation::CashFlow(f64::NAN)).is_err());
        assert_eq!(p, saved);
        assert_eq!(p.ledger_bits(), saved.ledger_bits());
    }

    #[test]
    fn marking_a_position_to_a_small_value_preserves_its_exposure() {
        let date = Date::parse("2026-01-01").unwrap();
        let holding = Holding {
            id: "a".into(),
            quantity: 1.0,
            mark: 1e15,
            ticker: None,
            sector: None,
        };
        let mut p = Portfolio::new(date, 1e15 + 100.0, Some(100.0), vec![holding]).unwrap();
        p.apply(&Mutation::Mark {
            id: "a".into(),
            price: 0.11,
        })
        .unwrap();
        assert_eq!(p.exposure(), Exposure::new(0.11, 0.0).unwrap());
        assert_eq!(p.nav(), 100.11);
        assert!(!p.is_flat());
    }
}
