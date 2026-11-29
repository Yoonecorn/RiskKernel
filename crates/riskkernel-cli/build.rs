fn main() {
    println!("cargo:rerun-if-env-changed=RISK_KERNEL_COMMIT");
    println!("cargo:rerun-if-env-changed=PROFILE");
    println!(
        "cargo:rustc-env=RISK_KERNEL_PROFILE={}",
        std::env::var("PROFILE").unwrap()
    );
}
