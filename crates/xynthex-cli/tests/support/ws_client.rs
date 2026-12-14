//! A client model of the WS JSON stream (`docs/design/gateway.md` 13.7),
//! as the frontend applies it, shared by the WS edge tests and the R-M4
//! gate (XM4-20 item 4).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use xynthex_ws::wire::Server;

/// A client of the JSON stream, as the frontend applies it (13.7).
#[derive(Default)]
#[allow(dead_code, reason = "each test reads its own fields")]
pub struct Client {
    pub books: BTreeMap<u32, BTreeMap<(String, u128), u64>>,
    pub inst_seq: BTreeMap<u32, u64>,
    pub def_seq: u64,
    pub ref_seq: u64,
    pub listed: BTreeSet<u32>,
    pub frames: usize,
    /// `(feedSeq, releaseT)` of the live frames since the last `releaseEnd`.
    pub live: Vec<(u128, u128)>,
    pub last_release: u128,
    /// The `releaseT` of the last `releaseEnd`.
    pub last_release_t: u128,
    pub releases: usize,
    /// The instrument whose last `bookSnapshot` part was the last frame,
    /// with the frames since being its last mark and funding rate.
    pub after_snapshot: Option<u32>,
}

fn digits(v: &Value) -> u128 {
    let s = v
        .as_str()
        .expect("an integer is a digit string on the wire");
    assert!(s.bytes().all(|b| b.is_ascii_digit()), "{s}");
    s.parse().expect("digits")
}

impl Client {
    /// Applies one text frame.
    pub fn apply(&mut self, text: &str) {
        self.frames += 1;
        let v: Value = serde_json::from_str(text).expect("JSON");
        // Every frame decodes to the shared wire type (I24: no float, no wall time).
        let _: Server = serde_json::from_str(text).expect("a protocol frame");
        let ty = v["type"].as_str().expect("type");
        let inst = v["instrument"]
            .as_u64()
            .map(|i| u32::try_from(i).expect("u32"));
        let next = |seq: &mut BTreeMap<u32, u64>, id: u32, got: u64| {
            let held = seq.entry(id).or_insert(0);
            assert_eq!(got, *held + 1, "I27: instSeq contiguous for {id}");
            *held = got;
        };
        // Right after a book snapshot, its instrument's last mark and
        // funding rate at the snapshot's `instSeq` (13.8.2): snapshot
        // frames, applied without moving the counter.
        let snapshot_value = matches!(ty, "mark" | "fundingRate")
            && inst.is_some()
            && inst == self.after_snapshot
            && inst.and_then(|i| self.inst_seq.get(&i).copied())
                == Some(u64::try_from(digits(&v["instSeq"])).expect("u64"));
        // I19, I17: a live frame goes out with its release, carrying that
        // release's `feedSeq` and `releaseT`, before its `releaseEnd`.
        if !snapshot_value
            && matches!(
                ty,
                "bookDelta"
                    | "trade"
                    | "mark"
                    | "fundingRate"
                    | "instrumentStatus"
                    | "indexValue"
                    | "optionForward"
                    | "fixing"
                    | "settlement"
            )
        {
            self.live
                .push((digits(&v["feedSeq"]), digits(&v["releaseT"])));
        }
        if ty == "releaseEnd" {
            let end = (digits(&v["feedSeq"]), digits(&v["releaseT"]));
            for l in self.live.drain(..) {
                assert_eq!(
                    l, end,
                    "a live frame carries its release's feedSeq and releaseT"
                );
            }
            assert!(end.0 > self.last_release, "releases in feedSeq order");
            self.last_release = end.0;
            self.last_release_t = end.1;
            self.releases += 1;
        }
        match ty {
            "instrumentDefinition" => {
                let id = inst.expect("id");
                if self.listed.insert(id) {
                    self.books.entry(id).or_default();
                    self.inst_seq.entry(id).or_insert(0);
                }
                let d = u64::try_from(digits(&v["defSeq"])).expect("u64");
                assert!(d >= self.def_seq.min(d));
                self.def_seq = self.def_seq.max(d);
            }
            "instrumentStatus" => {
                let d = u64::try_from(digits(&v["defSeq"])).expect("u64");
                assert_eq!(d, self.def_seq + 1, "I27: defSeq contiguous");
                self.def_seq = d;
            }
            "definitionsEnd" => self.def_seq = u64::try_from(digits(&v["defSeq"])).expect("u64"),
            "bookSnapshot" => {
                let id = inst.expect("id");
                let book = self.books.entry(id).or_default();
                if v["part"] == json!(0) {
                    book.clear();
                }
                for l in v["levels"].as_array().expect("levels") {
                    let qty = u64::try_from(digits(&l["qty"])).expect("u64");
                    book.insert(
                        (
                            l["side"].as_str().expect("side").to_owned(),
                            digits(&l["price"]),
                        ),
                        qty,
                    );
                }
                self.inst_seq
                    .insert(id, u64::try_from(digits(&v["instSeq"])).expect("u64"));
            }
            "bookDelta" => {
                let id = inst.expect("id");
                next(
                    &mut self.inst_seq,
                    id,
                    u64::try_from(digits(&v["instSeq"])).expect("u64"),
                );
                let book = self.books.entry(id).or_default();
                for l in v["levels"].as_array().expect("levels") {
                    let key = (
                        l["side"].as_str().expect("side").to_owned(),
                        digits(&l["price"]),
                    );
                    let qty = u64::try_from(digits(&l["qty"])).expect("u64");
                    if qty == 0 {
                        book.remove(&key);
                    } else {
                        book.insert(key, qty);
                    }
                }
            }
            "mark" | "fundingRate" if snapshot_value => {}
            "trade" | "mark" | "fundingRate" => {
                let id = inst.expect("id");
                next(
                    &mut self.inst_seq,
                    id,
                    u64::try_from(digits(&v["instSeq"])).expect("u64"),
                );
            }
            "indexValue" | "optionForward" | "fixing" | "settlement" => {
                let r = u64::try_from(digits(&v["refSeq"])).expect("u64");
                assert_eq!(r, self.ref_seq + 1, "I27: refSeq contiguous");
                self.ref_seq = r;
            }
            "refSnapshot" => self.ref_seq = u64::try_from(digits(&v["refSeq"])).expect("u64"),
            _ => {}
        }
        if ty == "bookSnapshot" && v["lastPart"] == json!(true) {
            self.after_snapshot = inst;
        } else if !snapshot_value {
            self.after_snapshot = None;
        }
    }
}
