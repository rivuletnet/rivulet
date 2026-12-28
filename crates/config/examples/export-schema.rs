//! Print the configuration schema, as checked in at
//! `crates/config/schema/config.json`, to standard output.
fn main() {
    print!("{}", rivulet_config::schema::schema_text());
}
