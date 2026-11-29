use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const PORTFOLIO: &str =
    r#"{"schema_version":"1","base_currency":"USD","as_of":"2026-06-30","nav":1361,"cash":1000}"#;
const HOLDINGS: &str = "instrument_id,quantity,mark_price\nZ,1,8\nF,1,11\nE,2,50\nD,-5,18\nC,-3,40\nB,7,31\nA,10,23.50\n";
const MIXED_PORTFOLIO: &str = r#"{"schema_version":"1","base_currency":"USD","as_of":"2026-06-30","nav":2155.85,"cash":1200}"#;
const MIXED_HOLDINGS: &str =
    "instrument_id,quantity,mark_price\nUSO,3,66.67\nTLT,-6,95.13\nSPY,8,120.05\nGLD,2,183.11\n";

fn stress(case: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_riskkernel"));
    command
        .args(["stress", "--case"])
        .arg(case)
        .arg("--scenario")
        .arg(case.join("scenario.json"))
        .arg("--no-diagnostics");
    command
}

fn write_case(case: &Path, portfolio: &str, holdings: &str, scenario: &str) {
    for (name, contents) in [
        ("portfolio.json", portfolio),
        ("holdings.csv", holdings),
        ("scenario.json", scenario),
    ] {
        fs::write(case.join(name), contents).unwrap();
    }
}

fn assert_inputs(case: &Path, portfolio: &str, holdings: &str, scenario: &str) {
    for (name, contents) in [
        ("portfolio.json", portfolio),
        ("holdings.csv", holdings),
        ("scenario.json", scenario),
    ] {
        assert_eq!(fs::read(case.join(name)).unwrap(), contents.as_bytes());
    }
    assert_eq!(fs::read_dir(case).unwrap().count(), 3);
}

fn money(value: &Value, expected: f64) {
    let amount = value.as_f64().unwrap_or_else(|| panic!("{value}"));
    assert!((amount - expected).abs() <= 1e-9, "{amount} != {expected}");
}

fn report(
    output: Output,
    scenario: &str,
    nav: f64,
    cash: f64,
    total: f64,
    expected: &[(&str, f64, Option<f64>, f64)],
) {
    assert!(output.status.success(), "{output:?}");
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(doc["schema_version"], "1");
    assert_eq!(doc["command"], "stress");
    let metadata = &doc["metadata"];
    assert_eq!(metadata["currency"], "USD");
    assert_eq!(metadata["portfolio_revision"], 0);
    assert_eq!(metadata["inputs"].as_array().unwrap().len(), 3);
    money(&metadata["nav"], nav);

    let results = &doc["results"];
    assert_eq!(results["scenario"], scenario);
    money(&results["cash_usd"], cash);
    money(&results["portfolio_pnl_usd"], total);

    let positions = results["positions"].as_array().unwrap();
    assert_eq!(positions.len(), expected.len());
    for (position, (id, signed_value, shock, pnl)) in positions.iter().zip(expected) {
        assert_eq!(position["instrument_id"], *id);
        money(&position["position_value_usd"], *signed_value);
        money(&position["pnl_usd"], *pnl);
        assert_eq!(position["price_return"].as_f64(), *shock);
        assert_eq!(
            position["status"],
            if shock.is_some() {
                "shocked"
            } else {
                "unshocked"
            }
        );
        if shock.is_none() {
            assert!(position["price_return"].is_null());
        }
    }
    let position_sum: f64 = positions
        .iter()
        .map(|position| position["pnl_usd"].as_f64().unwrap())
        .sum();
    assert!((position_sum - results["portfolio_pnl_usd"].as_f64().unwrap()).abs() <= 0.01);
}

#[test]
fn rising_and_falling_long_and_short_positions_and_cash() {
    let dir = tempfile::tempdir().unwrap();
    let scenario = r#"{"schema_version":"1","name":"Direction and boundaries","shocks":[
        {"instrument_id":"Z","price_return":-1},
        {"instrument_id":"F","price_return":0},
        {"instrument_id":"D","price_return":-0.5},
        {"instrument_id":"C","price_return":0.25},
        {"instrument_id":"B","price_return":-0.2},
        {"instrument_id":"A","price_return":0.1}
    ]}"#;
    write_case(dir.path(), PORTFOLIO, HOLDINGS, scenario);
    report(
        stress(dir.path()).output().unwrap(),
        "Direction and boundaries",
        1361.0,
        1000.0,
        -12.9,
        &[
            ("A", 235.0, Some(0.1), 23.5),
            ("B", 217.0, Some(-0.2), -43.4),
            ("C", -120.0, Some(0.25), -30.0),
            ("D", -90.0, Some(-0.5), 45.0),
            ("E", 100.0, None, 0.0),
            ("F", 11.0, Some(0.0), 0.0),
            ("Z", 8.0, Some(-1.0), -8.0),
        ],
    );
    assert_inputs(dir.path(), PORTFOLIO, HOLDINGS, scenario);
}

#[test]
fn mixed_equity_treasury_and_oil_shocks_keep_subcent_pnl() {
    let dir = tempfile::tempdir().unwrap();
    let scenario = r#"{"schema_version":"1","name":"Equities down, Treasuries and oil up","shocks":[
        {"instrument_id":"USO","price_return":0.121},
        {"instrument_id":"SPY","price_return":-0.0735},
        {"instrument_id":"TLT","price_return":0.0425}
    ]}"#;
    write_case(dir.path(), MIXED_PORTFOLIO, MIXED_HOLDINGS, scenario);
    report(
        stress(dir.path()).output().unwrap(),
        "Equities down, Treasuries and oil up",
        2155.85,
        1200.0,
        -70.64634,
        &[
            ("GLD", 366.22, None, 0.0),
            ("SPY", 960.4, Some(-0.0735), -70.5894),
            ("TLT", -570.78, Some(0.0425), -24.25815),
            ("USO", 200.01, Some(0.121), 24.20121),
        ],
    );
    assert_inputs(dir.path(), MIXED_PORTFOLIO, MIXED_HOLDINGS, scenario);
}

fn assert_failure(output: Output, expected: i32) {
    assert_eq!(output.status.code(), Some(expected), "{output:?}");
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    let error: Value = serde_json::from_str(stderr.lines().last().unwrap()).unwrap();
    assert_eq!(error["error"]["exit_code"], expected);
    assert!(error["error"]["message"].is_string());
}

#[test]
fn invalid_scenarios_and_overflow_publish_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let standard = |shocks: &str| {
        format!(r#"{{"schema_version":"1","name":"Validation","shocks":[{shocks}]}}"#)
    };
    let invalid = [
        standard(r#"{"instrument_id":"a","price_return":0.1}"#),
        standard(r#"{"instrument_id":"A","price_return":0.1},{"instrument_id":"A","price_return":0.2}"#),
        standard(""),
        standard(r#"{"instrument_id":"A","price_return":-1.01}"#),
        standard(r#"{"instrument_id":"A","price_return":"0.1"}"#),
        standard(r#"{"instrument_id":"A","price_return":NaN}"#),
        standard(r#"{"instrument_id":"A","price_return":1e309}"#),
        standard(r#"{"instrument_id":"A"}"#),
        standard(r#"{"instrument_id":"A","price_return":0.1,"unexpected":true}"#),
        standard(r#"{"instrument_id":"A","price_return":0.1,"price_return":0.2}"#),
        standard(r#"["A",0.1]"#),
        r#"["1","Validation",[{"instrument_id":"A","price_return":0.1}]]"#.into(),
        r#"{"schema_version":"2","name":"Validation","shocks":[{"instrument_id":"A","price_return":0.1}]}"#.into(),
        r#"{"schema_version":"1","name":"  ","shocks":[{"instrument_id":"A","price_return":0.1}]}"#.into(),
    ];
    let overflow = [
        standard(r#"{"instrument_id":"A","price_return":1e308}"#),
        standard(
            r#"{"instrument_id":"A","price_return":5e305},{"instrument_id":"B","price_return":5e305}"#,
        ),
    ];
    let result = dir.path().join("result.json");
    for (examples, exit) in [(invalid.as_slice(), 3), (overflow.as_slice(), 4)] {
        for scenario in examples {
            write_case(dir.path(), PORTFOLIO, HOLDINGS, scenario);
            assert_failure(
                stress(dir.path())
                    .arg("--output")
                    .arg(&result)
                    .output()
                    .unwrap(),
                exit,
            );
            assert!(!result.exists(), "{scenario}");
            assert_inputs(dir.path(), PORTFOLIO, HOLDINGS, scenario);
        }
    }
}

#[test]
fn rejects_invalid_base_portfolio_and_input_output_aliases() {
    let dir = tempfile::tempdir().unwrap();
    let scenario = r#"{"schema_version":"1","name":"Validation","shocks":[{"instrument_id":"A","price_return":0.1}]}"#;
    let invalid_holdings = "instrument_id,quantity,mark_price\nA,10,0\n";
    write_case(dir.path(), PORTFOLIO, invalid_holdings, scenario);
    let result = dir.path().join("result.json");
    assert_failure(
        stress(dir.path())
            .arg("--output")
            .arg(&result)
            .output()
            .unwrap(),
        3,
    );
    assert!(!result.exists());
    assert_inputs(dir.path(), PORTFOLIO, invalid_holdings, scenario);

    write_case(dir.path(), PORTFOLIO, HOLDINGS, scenario);
    for input in ["portfolio.json", "holdings.csv", "scenario.json"] {
        assert_failure(
            stress(dir.path())
                .arg("--force")
                .arg("--output")
                .arg(dir.path().join(input))
                .output()
                .unwrap(),
            3,
        );
        assert_inputs(dir.path(), PORTFOLIO, HOLDINGS, scenario);
    }
    #[cfg(unix)]
    {
        let output_dir = tempfile::tempdir().unwrap();
        let output = output_dir.path().join("result.json");
        let holdings = dir.path().join("holdings.csv");
        std::os::unix::fs::symlink(&holdings, &output).unwrap();
        assert_failure(
            stress(dir.path())
                .arg("--force")
                .arg("--output")
                .arg(&output)
                .output()
                .unwrap(),
            3,
        );
        assert_eq!(fs::read_link(output).unwrap(), holdings);
        assert_inputs(dir.path(), PORTFOLIO, HOLDINGS, scenario);
    }
}
