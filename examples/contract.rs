//! App of the contract test (tests/contract in aivory-monitor).

use std::collections::HashMap;

#[derive(Debug)]
struct ContractError(&'static str);

impl std::fmt::Display for ContractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for ContractError {}

#[inline(never)]
fn place_a() {
    let secret = std::env::var("CONTRACT_SECRET").unwrap_or_default();
    let context = HashMap::from([("password".to_string(), serde_json::json!(secret))]);
    aivory_monitor::capture_error_with_context(&ContractError("contract-a"), context);
}

#[inline(never)]
fn place_b() {
    aivory_monitor::capture_error(&ContractError("contract-b"));
}

fn main() {
    aivory_monitor::init(aivory_monitor::Config::default());
    std::thread::sleep(std::time::Duration::from_millis(1500));
    place_a();
    place_b();
    panic!("contract-crash");
}
