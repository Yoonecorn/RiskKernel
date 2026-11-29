use super::*;
use riskkernel_core::Sum;
use riskkernel_data::read_stress_scenario;

pub(super) fn execute(
    files: &Files,
    portfolio: &Portfolio,
    mut inputs: Vec<Value>,
    path: &Path,
    start: Instant,
) -> Result<Value> {
    let scenario = read_stress_scenario(path)?;
    if let Some(output) = &files.output {
        for input in [&files.portfolio(), &files.holdings(), path] {
            if aliases_input(input, output)? {
                return Err(Error::input(format!(
                    "stress output cannot overwrite input {}",
                    input.display()
                )));
            }
        }
    }
    inputs.push(files.provenance(path)?);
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

fn aliases_input(input: &Path, output: &Path) -> Result<bool> {
    if scenarios::same_destination(input, output)? {
        return Ok(true);
    }
    #[cfg(unix)]
    {
        use std::fs;
        use std::os::unix::fs::MetadataExt;

        let output_info = match fs::metadata(output) {
            Ok(info) => info,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(Error::io(format!("{}: {err}", output.display()))),
        };
        let input_info =
            fs::metadata(input).map_err(|err| Error::io(format!("{}: {err}", input.display())))?;
        Ok(input_info.dev() == output_info.dev() && input_info.ino() == output_info.ino())
    }
    #[cfg(not(unix))]
    Ok(false)
}
