//! The published dictionary (`docs/design/gateway.md` 12.2): the file
//! `dict/xynthex-fix44.xml` is the extended dictionary written as QuickFIX
//! XML, and it loads back with the session and order entry extensions.
//! `XYNTHEX_BLESS=1` rewrites the file.

use ironfix_dictionary::Dictionary;
use xynthex_fix::{
    ACCOUNT_SEQ, CANCEL_ON_DISCONNECT, OWNER_SESSION, to_quickfix_xml, xynthex_fix44,
};

const PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/dict/xynthex-fix44.xml");

#[test]
fn the_published_dictionary_is_current_and_loads() {
    let text = to_quickfix_xml(&xynthex_fix44().unwrap());
    if std::env::var_os("XYNTHEX_BLESS").is_some() {
        std::fs::write(PATH, &text).unwrap();
    }
    let published = std::fs::read_to_string(PATH).expect("the published dictionary");
    assert!(
        published == text,
        "dict/xynthex-fix44.xml is stale: rerun with XYNTHEX_BLESS=1"
    );
    let loaded = Dictionary::from_quickfix_xml(&published).unwrap();
    let er = loaded.get_message("8").unwrap();
    let owner = er.fields().iter().find(|f| f.tag == OWNER_SESSION).unwrap();
    assert!(owner.required);
    let seq = er.fields().iter().find(|f| f.tag == ACCOUNT_SEQ).unwrap();
    assert!(!seq.required);
    let logon = loaded.get_message("A").unwrap();
    assert!(logon.fields().iter().any(|f| f.tag == CANCEL_ON_DISCONNECT));
    assert!(
        loaded
            .get_message("9")
            .unwrap()
            .fields()
            .iter()
            .any(|f| f.tag == OWNER_SESSION)
    );
}
