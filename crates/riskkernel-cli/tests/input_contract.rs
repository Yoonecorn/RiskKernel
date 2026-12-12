use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn demo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../datasets/demo")
}

fn cli(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_riskkernel"));
    command
        .arg("--case")
        .arg(demo())
        .arg("--no-diagnostics")
        .args(args);
    command
}

fn report(output: Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn assert_receipt(input: &Value, path: &Path, bytes: &[u8]) {
    assert_eq!(input["path"], json!(path));
    assert_eq!(input["bytes"], bytes.len());
    assert_eq!(input["sha256"], format!("{:x}", Sha256::digest(bytes)));
}

#[test]
fn regular_file_receipts_cover_all_input_types() {
    let scratch = tempfile::tempdir().unwrap();
    let scenario = scratch.path().join("scenario.json");
    let scenario_bytes = br#"{"schema_version":"1","name":"test","shocks":[{"instrument_id":"A","price_return":-0.1},{"instrument_id":"B","price_return":0.2}]}"#;
    fs::write(&scenario, scenario_bytes).unwrap();
    let stress = report(
        cli(&["stress", "--hash-inputs", "--scenario"])
            .arg(&scenario)
            .output()
            .unwrap(),
    );
    assert_receipt(&stress["metadata"]["inputs"][2], &scenario, scenario_bytes);
    let prices = scratch.path().join("prices.csv");
    let price_bytes = b"date,instrument_id,adjusted_price\n2026-06-26,A,10\n2026-06-26,B,10\n2026-06-29,A,11\n2026-06-29,B,10\n2026-06-30,A,12\n2026-06-30,B,11\n";
    fs::write(&prices, price_bytes).unwrap();
    let risk = report(
        cli(&["risk", "--hash-inputs", "--prices"])
            .arg(&prices)
            .output()
            .unwrap(),
    );
    assert_receipt(&risk["metadata"]["inputs"][3], &prices, price_bytes);
    for (args, expected) in [
        (&["what-if"][..], &["trades.csv"][..]),
        (&["replay"][..], &["events.csv", "observations.csv"][..]),
    ] {
        let value = report(cli(args).arg("--hash-inputs").output().unwrap());
        let inputs = value["metadata"]["inputs"].as_array().unwrap();
        let names = [
            "portfolio.json",
            "holdings.csv",
            "market_manifest.json",
            "returns.csv",
        ]
        .into_iter()
        .chain(expected.iter().copied());
        assert_eq!(inputs.len(), names.clone().count());
        for (input, name) in inputs.iter().zip(names) {
            let path = demo().join(name);
            assert_receipt(input, &path, &fs::read(&path).unwrap());
        }
    }
}

#[cfg(unix)]
#[test]
fn stdin_receipts_match_regular_files_in_exposure_and_jsonl_replay() {
    use std::{io::Write, process::Stdio};

    for (args, flag, name, index) in [
        (&["exposure"][..], "--portfolio", "portfolio.json", 0),
        (
            &["replay", "--output-mode", "jsonl"][..],
            "--events",
            "events.csv",
            4,
        ),
    ] {
        let path = demo().join(name);
        let bytes = fs::read(&path).unwrap();
        let file = cli(args)
            .args(["--hash-inputs", flag])
            .arg(&path)
            .output()
            .unwrap();
        let mut child = cli(args)
            .args(["--hash-inputs", flag, "/dev/stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&bytes).unwrap();
        let pipe = child.wait_with_output().unwrap();
        let parse = |output: Output| {
            assert!(output.status.success(), "{output:?}");
            if args[0] == "replay" {
                let stdout = String::from_utf8(output.stdout).unwrap();
                let last: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
                assert_eq!(last["status"], "complete");
                assert_eq!(stdout.lines().count(), 6);
                last["summary"].clone()
            } else {
                report(output)
            }
        };
        let file = parse(file);
        let mut pipe = parse(pipe);
        let input = &mut pipe["metadata"]["inputs"][index];
        assert_receipt(input, Path::new("/dev/stdin"), &bytes);
        input["path"] = json!(path);
        assert_eq!(pipe, file);
    }
}

#[test]
fn portfolio_and_market_manifest_require_objects_with_known_unique_keys() {
    let scratch = tempfile::tempdir().unwrap();
    for (flag, name, array) in [
        (
            "--portfolio",
            "portfolio.json",
            r#"["1","USD","2026-06-30",1000,950]"#,
        ),
        (
            "--market-manifest",
            "market_manifest.json",
            r#"["1","simple","demo","2026-06-30",null,null]"#,
        ),
    ] {
        let path = scratch.path().join(name);
        let original = fs::read_to_string(demo().join(name)).unwrap();
        fs::write(&path, &original).unwrap();
        report(cli(&["risk", flag]).arg(&path).output().unwrap());
        let fields = original.trim().strip_suffix('}').unwrap();
        for (contents, error) in [
            (array.to_string(), "a JSON object"),
            (format!(r#"{fields},"extra":0}}"#), "unknown field"),
            (
                format!(r#"{fields},"schema_version":"1"}}"#),
                "duplicate field",
            ),
        ] {
            fs::write(&path, contents).unwrap();
            let output = cli(&["risk", flag]).arg(&path).output().unwrap();
            assert_eq!(output.status.code(), Some(3), "{output:?}");
            assert!(output.stdout.is_empty());
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(stderr.contains(error), "{stderr}");
        }
    }
}
