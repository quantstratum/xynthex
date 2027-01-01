//! Issue #4: the committed OpenAPI document of the REST edge,
//! `openapi/xynthex.json` at the workspace root, is what the code
//! generates, and it documents every public route of the edge's router and
//! no operator route.
//!
//! To regenerate the document after changing an answer or an annotation:
//!
//! ```text
//! XYNTHEX_OPENAPI_WRITE=1 cargo test -p xynthex-ws --test openapi
//! ```

use std::collections::BTreeSet;
use std::path::PathBuf;

/// The routes of the router that the document leaves out on purpose: the
/// WebSocket upgrade (documented with the WebSocket API) and the
/// operator's run control and account administration.
const NOT_DOCUMENTED: [&str; 10] = [
    "/api/v1/admin/state",
    "/api/v1/admin/accounts/{id}",
    "/api/v1/admin/roster",
    "/api/v1/admin/roster/close",
    "/ws",
    "/api/v1/run/speed",
    "/api/v1/run/stop",
    "/api/v1/admin/account/open",
    "/api/v1/admin/account/adjust",
    "/api/v1/admin/revoke",
];

fn committed() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../openapi/xynthex.json")
}

#[test]
fn the_committed_document_is_the_generated_one() {
    let generated = xynthex_ws::openapi::document_json().expect("the document serializes");
    let path = committed();
    if std::env::var_os("XYNTHEX_OPENAPI_WRITE").is_some() {
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("openapi/");
        std::fs::write(&path, &generated).expect("write the document");
        return;
    }
    let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        on_disk == generated,
        "{} is not what the code generates; regenerate it with\n\n    \
         XYNTHEX_OPENAPI_WRITE=1 cargo test -p xynthex-ws --test openapi\n\n\
         and commit the result",
        path.display()
    );
}

/// The `.route("...")` paths of the server's router, read from its source
/// before its unit tests.
fn routed() -> BTreeSet<String> {
    let src =
        std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/server.rs"))
            .expect("server.rs");
    let mut out = BTreeSet::new();
    let mut rest = src.split("\n#[cfg(test)]\n").next().expect("source");
    while let Some(at) = rest.find(".route(") {
        rest = &rest[at + ".route(".len()..];
        let open = rest.find('"').expect("a path literal");
        let tail = &rest[open + 1..];
        let close = tail.find('"').expect("a closed literal");
        out.insert(tail[..close].to_owned());
        rest = &tail[close..];
    }
    out
}

#[test]
fn every_public_route_is_documented_and_no_other() {
    let doc = serde_json::to_value(xynthex_ws::openapi::document()).expect("json");
    let documented: BTreeSet<String> = doc["paths"]
        .as_object()
        .expect("paths")
        .keys()
        .cloned()
        .collect();
    let routed = routed();
    assert!(routed.len() > 10, "the scan read the router: {routed:?}");
    let public: BTreeSet<String> = routed
        .iter()
        .filter(|p| !NOT_DOCUMENTED.contains(&p.as_str()))
        .cloned()
        .collect();
    assert_eq!(documented, public, "documented paths against the router's");
    for p in NOT_DOCUMENTED {
        assert!(
            routed.contains(p),
            "{p} is still routed (update NOT_DOCUMENTED)"
        );
    }
    // GET, and the writes of the order entry (issue #24) under their own
    // paths; every operation but the public two needs the bearer token.
    let writes = [
        "/api/v1/orders",
        "/api/v1/orders/{orderId}",
        "/api/v1/client-orders/{clOrdId}",
        "/api/v1/triggers",
        "/api/v1/triggers/{clOrdId}",
        "/api/v1/session",
        "/api/v1/account/position-mode",
    ];
    for (path, item) in doc["paths"].as_object().expect("paths") {
        let methods: Vec<&String> = item.as_object().expect("item").keys().collect();
        if writes.contains(&path.as_str()) {
            assert!(
                methods
                    .iter()
                    .all(|m| ["get", "post", "put", "delete"].contains(&m.as_str())),
                "{path}: {methods:?}"
            );
        } else {
            assert_eq!(methods, ["get"], "{path}");
        }
        let open = ["/api/v1/status", "/api/v1/openapi.json"].contains(&path.as_str());
        for (method, op) in item.as_object().expect("item") {
            assert_eq!(op.get("security").is_none(), open, "{method} {path}");
        }
    }
}

#[test]
fn the_document_is_openapi_3_1_with_the_crate_version() {
    let doc = serde_json::to_value(xynthex_ws::openapi::document()).expect("json");
    assert_eq!(doc["openapi"], "3.1.0");
    assert_eq!(doc["info"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        doc["components"]["securitySchemes"]["bearer"]["scheme"],
        "bearer"
    );
}

/// Every `$ref` of the document names a schema it holds.
#[test]
fn every_reference_resolves() {
    fn walk(v: &serde_json::Value, doc: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(m) => {
                if let Some(r) = m.get("$ref").and_then(serde_json::Value::as_str) {
                    let name = r.strip_prefix("#/components/schemas/").unwrap_or(r);
                    if doc["components"]["schemas"].get(name).is_none() {
                        out.push(r.to_owned());
                    }
                }
                for x in m.values() {
                    walk(x, doc, out);
                }
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, doc, out)),
            _ => {}
        }
    }
    let doc = serde_json::to_value(xynthex_ws::openapi::document()).expect("json");
    let mut dangling = Vec::new();
    walk(&doc, &doc, &mut dangling);
    assert!(dangling.is_empty(), "dangling references: {dangling:?}");
}

/// The names the crate's types take in the document: each `ToSchema`
/// derive's `#[schema(as = ...)]`, else the type's own name.
fn schema_names(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut lines = src.lines().map(str::trim);
    while let Some(line) = lines.next() {
        if !(line.starts_with("#[derive(") && line.contains("ToSchema")) {
            continue;
        }
        let mut renamed = None;
        for line in lines.by_ref() {
            if let Some(at) = line.strip_prefix("#[schema(as = ") {
                renamed = at.split([',', ')']).next().map(|n| n.trim().to_owned());
            }
            let mut words = line.split_whitespace().skip_while(|w| w.starts_with("pub"));
            if matches!(words.next(), Some("struct" | "enum")) {
                let own: String = words
                    .next()
                    .expect("a type name")
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                out.push(renamed.unwrap_or(own));
                break;
            }
        }
    }
    out
}

/// QA N46: utoipa keeps one schema per name, silently, so two types of
/// one name leave the answers of one of them documented as the other.
#[test]
fn no_two_types_share_a_schema_name() {
    fn sources(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).expect("a source directory") {
            let path = e.expect("an entry").path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|x| x == "rs") {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    sources(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    let names: Vec<String> = files
        .iter()
        .flat_map(|f| schema_names(&std::fs::read_to_string(f).expect("a source")))
        .collect();
    assert!(names.len() > 40, "the scan read the derives: {names:?}");
    let mut seen = BTreeSet::new();
    let twice: Vec<&String> = names.iter().filter(|n| !seen.insert(*n)).collect();
    assert!(twice.is_empty(), "schema names of two types: {twice:?}");
}
