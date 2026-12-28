//! Print the checked-in control schema to standard output, or with
//! `--words` its fixed strings (`crates/control/schema/words.txt`).
fn main() {
    let schema = rivulet_control::protocol_schema();
    if std::env::args().any(|a| a == "--words") {
        print!("{}", rivulet_control::schema_words(&schema));
    } else {
        println!("{}", serde_json::to_string_pretty(&schema).unwrap());
    }
}
