//! UniFFI's binding generator, built with the same UniFFI as the library
//! (`cargo run -p rivulet-embed --features bindgen --bin uniffi-bindgen`).
fn main() {
    uniffi::uniffi_bindgen_main()
}
