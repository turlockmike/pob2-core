//! Print `generate_schema(filter)` as pretty JSON: `cargo run -p pob2-sdk --example schema_dump [NAME]`.
fn main() {
    let filter = std::env::args().nth(1);
    let v = pob2_sdk::generate_schema(filter.as_deref());
    println!("{}", serde_json::to_string_pretty(&v).unwrap());
}
