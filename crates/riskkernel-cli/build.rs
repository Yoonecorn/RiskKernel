use std::{env, path::Path, process::Command};

fn main() {
    println!("cargo:rerun-if-env-changed=RISK_KERNEL_COMMIT");
    println!(
        "cargo:rustc-env=RISK_KERNEL_PROFILE={}",
        env::var("PROFILE").unwrap()
    );

    let root = Path::new("../..");
    let revision = if root.join(".git").exists() {
        watch_git_path(root, "HEAD");
        watch_git_path(root, "packed-refs");
        if let Some(branch) = git(root, &["symbolic-ref", "-q", "HEAD"]) {
            watch_git_path(root, &branch);
        }
        git(root, &["rev-parse", "--verify", "HEAD"])
    } else {
        None
    };
    if let Some(commit) = env::var("RISK_KERNEL_COMMIT")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or(revision)
    {
        assert!(
            (7..=64).contains(&commit.len()) && commit.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "RISK_KERNEL_COMMIT must be a hexadecimal Git revision"
        );
        println!("cargo:rustc-env=RISK_KERNEL_COMMIT={commit}");
    }
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .ok()?;
    output.status.success().then_some(())?;
    Some(String::from_utf8(output.stdout).ok()?.trim().to_owned())
}

fn watch_git_path(root: &Path, name: &str) {
    if let Some(path) = git(
        root,
        &["rev-parse", "--path-format=absolute", "--git-path", name],
    ) {
        // Cargo treats a missing watched path as perpetually changed.
        let path = Path::new(&path);
        if path.is_file() {
            println!("cargo:rerun-if-changed={}", path.display());
        } else if let Some(parent) = path.ancestors().skip(1).find(|path| path.is_dir()) {
            println!("cargo:rerun-if-changed={}", parent.display());
        }
    }
}
