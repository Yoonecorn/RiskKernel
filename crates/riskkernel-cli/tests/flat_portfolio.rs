use serde_json::Value;
use std::{fs, path::Path, process::Command};

const FLAT_EVENTS: &str = "sequence,date,event_type,instrument_id,delta_quantity,execution_price,fee,mark_price,cash_amount,observation_date\n\
    1,2026-06-30,mark,A,,,,0.11,,\n\
    2,2026-06-30,trade,A,-10,0.11,,,,\n\
    3,2026-06-30,trade,B,5,10,,,,\n";

fn replay(events: &Path, representation: &str, method: &str) -> Value {
    let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../datasets/demo");
    let output = Command::new(env!("CARGO_BIN_EXE_riskkernel"))
        .args(["replay", "--case"])
        .arg(demo)
        .args([
            "--no-diagnostics",
            "--verify-every",
            "1",
            "--representation",
            representation,
        ])
        .args(["--method", method, "--events"])
        .arg(events)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{representation}/{method}: {output:?}"
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn full_close_resets_exposures_and_risk_without_discarding_small_positions() {
    let scratch = tempfile::tempdir().unwrap();
    let flat_path = scratch.path().join("flat.csv");
    let open_path = scratch.path().join("reopened.csv");
    fs::write(&flat_path, FLAT_EVENTS).unwrap();
    fs::write(
        &open_path,
        format!("{FLAT_EVENTS}4,2026-06-30,trade,A,1e-12,0.11,,,,\n"),
    )
    .unwrap();

    for representation in ["dense", "data", "auto"] {
        for method in ["gaussian", "historical"] {
            let report = replay(&flat_path, representation, method);
            assert_eq!(report["results"]["accepted"], 3);
            assert_eq!(report["results"]["checkpoint_count"], 3);
            let result = &report["results"]["final"];
            let exposure = &result["exposure"];
            assert_eq!(exposure["cash"], 901.1);
            assert_eq!(report["metadata"]["nav"], exposure["cash"]);
            for field in ["long", "short", "gross", "net"] {
                assert_eq!(exposure["dollars"][field], 0.0);
            }
            for position in exposure["positions"].as_array().unwrap() {
                assert_eq!(position["quantity"], 0.0);
            }
            assert!(exposure["concentration"].is_null());
            let risk = &result["risk"];
            for field in [
                "loss_mean",
                "variance",
                "volatility",
                "annualized_volatility",
            ] {
                assert_eq!(risk[field], 0.0);
            }
            for field in [
                "nav_volatility",
                "annualized_nav_volatility",
                "contributions",
            ] {
                assert!(risk[field].is_null(), "{field}: {risk}");
            }
            for tail in risk["tail"].as_array().unwrap() {
                assert_eq!(tail["var"], 0.0);
                assert_eq!(tail["es"], 0.0);
                assert!(tail["var_nav_fraction"].is_null());
                assert!(tail["es_nav_fraction"].is_null());
            }
            assert_eq!(
                report["null_reasons"]["results.nav_volatility"],
                "cash_only"
            );
            assert_eq!(
                report["null_reasons"]["results.contributions"],
                "zero_volatility"
            );

            let reopened = replay(&open_path, representation, method);
            let result = &reopened["results"]["final"];
            assert_eq!(reopened["results"]["accepted"], 4);
            assert_eq!(result["exposure"]["dollars"]["gross"], 1e-12 * 0.11);
            assert!(result["risk"]["nav_volatility"].as_f64().unwrap() > 0.0);
            assert!(result["risk"]["contributions"].is_object());
        }
    }
}

#[test]
fn small_marked_position_has_the_same_risk_before_and_after_refresh() {
    let scratch = tempfile::tempdir().unwrap();
    let marked_path = scratch.path().join("marked.csv");
    let refreshed_path = scratch.path().join("refreshed.csv");
    let header = FLAT_EVENTS.lines().next().unwrap();
    let marked = format!(
        "{header}\n\
        1,2026-06-30,trade,B,5,10,,,,\n\
        2,2026-06-30,model_refresh,,,,,,,\n\
        3,2026-06-30,mark,A,,,,1e-16,,\n"
    );
    fs::write(&marked_path, &marked).unwrap();
    fs::write(
        &refreshed_path,
        format!("{marked}4,2026-06-30,model_refresh,,,,,,,\n"),
    )
    .unwrap();

    for representation in ["dense", "data", "auto"] {
        let marked = replay(&marked_path, representation, "gaussian");
        let refreshed = replay(&refreshed_path, representation, "gaussian");
        assert_eq!(marked["results"]["checkpoint_count"], 3);
        assert_eq!(refreshed["results"]["checkpoint_count"], 4);
        let result = &marked["results"]["final"];
        assert_eq!(result["exposure"]["dollars"]["gross"], 1e-15);
        assert!(result["risk"]["volatility"].as_f64().unwrap() > 0.0);
        assert!(result["risk"]["contributions"].is_object());
        assert_eq!(result, &refreshed["results"]["final"]);
    }
}
