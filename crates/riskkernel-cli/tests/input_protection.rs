use std::{fs, path::Path, process::Command};

fn command(case: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_riskkernel"));
    command.args(args).arg("--case").arg(case).arg("--force");
    command
}

#[test]
fn named_output_never_replaces_an_input() {
    let case = tempfile::tempdir().unwrap();
    let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../datasets/demo");
    for entry in fs::read_dir(demo).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), case.path().join(entry.file_name())).unwrap();
    }

    for (args, input) in [
        (&["exposure"][..], "holdings.csv"),
        (&["validate"], "market_manifest.json"),
        (&["risk"], "returns.csv"),
        (&["what-if"], "trades.csv"),
        (&["simulate", "--scenarios", "1"], "returns.csv"),
        (&["reconcile"], "events.csv"),
        (&["replay", "--output-mode", "jsonl"], "events.csv"),
    ] {
        let input = case.path().join(input);
        let before = fs::read(&input).unwrap();
        let output = command(case.path(), args)
            .arg("--output")
            .arg(&input)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(3), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        assert_eq!(fs::read(input).unwrap(), before);
    }

    let holdings = case.path().join("holdings.csv");
    let alias = case.path().join("alias.csv");
    fs::hard_link(&holdings, &alias).unwrap();
    let before = fs::read(&holdings).unwrap();
    #[cfg(unix)]
    for flag in ["--output", "--export-losses"] {
        let output = command(case.path(), &["simulate", "--scenarios", "1"])
            .arg(flag)
            .arg(&alias)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(3), "{flag}: {output:?}");
        assert_eq!(fs::read(&alias).unwrap(), before);
    }

    let output = command(case.path(), &["exposure"])
        .arg("--output")
        .arg(case.path().join("report.json"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read(holdings).unwrap(), before);
}
