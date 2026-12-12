use super::*;
use riskkernel_core::Sum;
use riskkernel_data::read_stress_scenario_from;

pub(super) fn execute(
    files: &Files,
    portfolio: &Portfolio,
    mut inputs: Vec<Value>,
    path: &Path,
    start: Instant,
) -> Result<Value> {
    let mut input = files.input(path)?;
    let scenario = read_stress_scenario_from(&mut input)?;
    inputs.push(json!(input.provenance()));
    let load = milliseconds(start);
    let calc = Instant::now();
    for id in scenario.shocks.keys() {
        portfolio
            .position(id)
            .map_err(|_| Error::input(format!("unknown scenario instrument {id:?}")))?;
    }

    let mut positions = Vec::with_capacity(portfolio.holdings().len());
    let mut total = Sum::default();
    for holding in portfolio.holdings() {
        let position_value = holding.quantity * holding.mark;
        let shock = scenario.shocks.get(&holding.id).copied();
        let pnl = match shock {
            Some(price_return) => Error::finite(
                position_value * price_return,
                &format!("stress P&L for {:?}", holding.id),
            )?,
            None => 0.0,
        };
        total.add(pnl);
        positions.push(json!({
            "instrument_id": holding.id,
            "position_value_usd": position_value,
            "status": if shock.is_some() { "shocked" } else { "unshocked" },
            "price_return": shock,
            "pnl_usd": pnl,
        }));
    }
    let results = json!({
        "scenario": scenario.name,
        "cash_usd": portfolio.cash(),
        "portfolio_pnl_usd": Error::finite(total.total(), "portfolio stress P&L")?,
        "positions": positions,
    });
    Ok(envelope(
        "stress",
        metadata(portfolio, &inputs),
        results,
        Vec::new(),
        BTreeMap::new(),
        (!files.no_diagnostics)
            .then(|| json!({"timings_ms":{"load": load, "compute": milliseconds(calc)}})),
    ))
}
