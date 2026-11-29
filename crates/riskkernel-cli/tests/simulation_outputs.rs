use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn simulate(result: &Path, loss: &Path, force: bool) -> Output {
    let case = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../datasets/demo");
    let mut command = Command::new(env!("CARGO_BIN_EXE_riskkernel"));
    command
        .args(["simulate", "--case"])
        .arg(case)
        .args(["--scenarios", "128", "--output"])
        .arg(result)
        .arg("--export-losses")
        .arg(loss);
    if force {
        command.arg("--force");
    }
    command.output().unwrap()
}

fn assert_io_failure_at(output: Output, path: &Path) {
    assert_eq!(output.status.code(), Some(5));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    let json: serde_json::Value = serde_json::from_str(stderr.lines().last().unwrap()).unwrap();
    assert_eq!(json["error"]["exit_code"], 5);
    assert!(
        json["error"]["message"]
            .as_str()
            .unwrap()
            .contains(path.to_str().unwrap())
    );
}

#[test]
fn failed_result_publication_cleans_new_loss_and_restores_existing_loss() {
    let dir = tempfile::tempdir().unwrap();
    let result = dir.path().join("result");
    fs::create_dir(&result).unwrap();
    let existing = result.join("keep");
    fs::write(&existing, b"existing result").unwrap();
    let loss = dir.path().join("loss.f64");

    assert_io_failure_at(simulate(&result, &loss, true), &result);
    assert!(!loss.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    assert_eq!(fs::read(&existing).unwrap(), b"existing result");

    fs::write(&loss, b"existing loss").unwrap();
    assert_io_failure_at(simulate(&result, &loss, true), &result);
    assert_eq!(fs::read(&loss).unwrap(), b"existing loss");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    assert_eq!(fs::read(&existing).unwrap(), b"existing result");
}

#[test]
fn failed_loss_publication_preserves_existing_result() {
    let dir = tempfile::tempdir().unwrap();
    let result = dir.path().join("result.json");
    fs::write(&result, b"existing result").unwrap();
    let loss = dir.path().join("loss.f64");
    fs::create_dir(&loss).unwrap();
    let existing = loss.join("keep");
    fs::write(&existing, b"existing loss").unwrap();

    assert_io_failure_at(simulate(&result, &loss, true), &loss);
    assert_eq!(fs::read(&result).unwrap(), b"existing result");
    assert_eq!(fs::read(&existing).unwrap(), b"existing loss");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn success_overwrites_only_with_force_and_leaves_no_temporary_files() {
    let dir = tempfile::tempdir().unwrap();
    let result = dir.path().join("result.json");
    let loss = dir.path().join("loss.f64");
    let output = simulate(&result, &loss, false);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::metadata(&loss).unwrap().len(), 1024);
    let json: serde_json::Value = serde_json::from_slice(&fs::read(&result).unwrap()).unwrap();
    assert_eq!(json["command"], "simulate");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);

    fs::write(&result, b"existing result").unwrap();
    fs::write(&loss, b"existing loss").unwrap();
    assert_io_failure_at(simulate(&result, &loss, false), &result);
    assert_eq!(fs::read(&result).unwrap(), b"existing result");
    assert_eq!(fs::read(&loss).unwrap(), b"existing loss");

    let output = simulate(&result, &loss, true);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::metadata(&loss).unwrap().len(), 1024);
    let json: serde_json::Value = serde_json::from_slice(&fs::read(&result).unwrap()).unwrap();
    assert_eq!(json["command"], "simulate");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn existing_result_without_force_leaves_no_loss_or_staging_files() {
    let dir = tempfile::tempdir().unwrap();
    let result = dir.path().join("result.json");
    let loss = dir.path().join("loss.f64");
    fs::write(&result, b"existing result").unwrap();

    assert_io_failure_at(simulate(&result, &loss, false), &result);
    assert_eq!(fs::read(&result).unwrap(), b"existing result");
    assert!(!loss.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}
