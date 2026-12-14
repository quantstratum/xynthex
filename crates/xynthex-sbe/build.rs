//! Generates the SBE codecs from `schema/xynthex.xml` (gateway.md 13.5):
//! the schema is validated first, since `generate_from_xml` does not.

use std::path::PathBuf;

fn main() {
    let schema = "schema/xynthex.xml";
    println!("cargo:rerun-if-changed={schema}");
    let xml = std::fs::read_to_string(schema).expect("the schema");
    let parsed = ironsbe_schema::parse_schema(&xml).expect("a valid SBE schema");
    ironsbe_schema::validation::validate_schema(&parsed).expect("the schema validates");
    let code = ironsbe_codegen::generate_from_xml(&xml).expect("codegen");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("xynthex_sbe.rs");
    std::fs::write(out, code).expect("write the codecs");
}
