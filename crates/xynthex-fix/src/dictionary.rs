//! The FIX 4.4 dictionary with the Xynthex session extensions
//! (`docs/design/gateway.md` 12.2): `CancelOnDisconnect (20001)` on the
//! Logon, and `CashDecimals (20017)` and `XyzQuantum (20018)` on the Logon
//! response; `AccountSeq (20002)`, `OwnerSession (20006)` and
//! `AccountReportReqID (20003)` on `8` and `9`; and the published QuickFIX
//! XML file (`dict/xynthex-fix44.xml`) the gate client loads.

use ironfix_dictionary::{
    Dictionary, FieldDef, FieldRef, FieldType, GroupDef, Member, MemberRef, MessageCategory,
    MessageDef,
};

/// The published dictionary, QuickFIX XML (`dict/xynthex-fix44.xml`).
pub const DICTIONARY_XML: &str = include_str!("../dict/xynthex-fix44.xml");

/// `CancelOnDisconnect (20001)`, `Y` or `N`, optional on the Logon.
pub const CANCEL_ON_DISCONNECT: u32 = 20_001;
/// `CashDecimals (20017)` on the Logon response.
pub const CASH_DECIMALS: u32 = 20_017;
/// `XyzQuantum (20018)` on the Logon response.
pub const XYZ_QUANTUM: u32 = 20_018;

/// `AccountSeq (20002)` on `8` and `9`.
pub const ACCOUNT_SEQ: u32 = 20_002;
/// `AccountReportReqID (20003)` on a replayed `8` or `9`.
pub const ACCOUNT_REPORT_REQ_ID: u32 = 20_003;
/// `OwnerSession (20006)` on `8` and `9`.
pub const OWNER_SESSION: u32 = 20_006;
/// `FromAccountSeq (20004)` on `U1`.
pub const FROM_ACCOUNT_SEQ: u32 = 20_004;
/// `AccountReportStatusType (20005)` on `U2`: `0` gap, `1` end.
pub const ACCOUNT_REPORT_STATUS_TYPE: u32 = 20_005;
/// `LatestAccountSeq (20007)` on the end `U2`.
pub const LATEST_ACCOUNT_SEQ: u32 = 20_007;
/// `LiquidationStatus (20008)` on `U3`: `0` started, `1` ended.
pub const LIQUIDATION_STATUS: u32 = 20_008;
/// `LiquidationOutcome (20009)` on the `U3` of a pass's end.
pub const LIQUIDATION_OUTCOME: u32 = 20_009;
/// `AdlLots (20010)` on an ADL `8`.
pub const ADL_LOTS: u32 = 20_010;
/// `AdlPosition (20011)` on an ADL `8`.
pub const ADL_POSITION: u32 = 20_011;
/// `AdlCash (20012)` on an ADL `8`, signed quanta.
pub const ADL_CASH: u32 = 20_012;
/// `AdlAtMark (20013)` on an ADL `8`.
pub const ADL_AT_MARK: u32 = 20_013;

/// `TriggerSource (20019)` on a trigger `D` and its `8`: 1 last (the
/// default), 2 mark, 3 index (XM8-15b decision (b)).
pub const TRIGGER_SOURCE: u32 = 20_019;

/// `TriggerDirection (20020)` on a trigger's `8`: 1 at or above, 2 at or
/// below (XM8-15b), explicit since a limit child's `OrdType 4` cannot say
/// it for a limit if touched placed over WS or SBE.
pub const TRIGGER_DIRECTION: u32 = 20_020;

/// `OcoGroup (20021)` on a trigger `D` and its `8` (issue #23): the
/// session's OCO group, a decimal `u64` (absent or `0` for none); when one
/// trigger of a group fires, the others are cancelled with `Text Oco`.
pub const OCO_GROUP: u32 = 20_021;

/// `MinPriceIncrement (969)`: the standard field, added to the 4.4
/// dictionary for `y` (12.5).
pub const MIN_PRICE_INCREMENT: u32 = 969;
/// `LotSize (20014)` on `y`.
pub const LOT_SIZE: u32 = 20_014;
/// `MaxTradeVol (20016)` on `y`.
pub const MAX_TRADE_VOL: u32 = 20_016;

/// An owned member from a borrowed one.
fn owned(m: MemberRef<'_>) -> Member {
    match m {
        MemberRef::Field(f) => Member::Field(f.clone()),
        MemberRef::Group(g) => Member::Group(g.clone()),
        MemberRef::Component(c) => Member::Component(c.clone()),
    }
}

/// Adds `fields` (tag, name) to the end of group `count_tag`'s entries in
/// message `msg_type`.
fn extend_group(dict: &mut Dictionary, msg_type: &str, count_tag: u32, fields: &[(u32, &str)]) {
    let Some(message) = dict.get_message(msg_type) else {
        return;
    };
    let members: Vec<Member> = message
        .members()
        .map(|m| match m {
            MemberRef::Group(g) if g.count_tag == count_tag => {
                let mut entry: Vec<Member> = g.members().map(owned).collect();
                for (tag, name) in fields {
                    entry.push(Member::Field(FieldRef {
                        tag: *tag,
                        name: (*name).into(),
                        required: false,
                    }));
                }
                Member::Group(GroupDef::new(
                    g.count_tag,
                    g.name.clone(),
                    g.delimiter_tag,
                    g.required,
                    entry,
                ))
            }
            other => owned(other),
        })
        .collect();
    let rebuilt = MessageDef::new(msg_type, message.name.clone(), message.category, members);
    dict.add_message(rebuilt);
}

/// A new application message `msg_type` named `name` with `members`.
fn add_message(dict: &mut Dictionary, msg_type: &str, name: &str, members: &[(u32, &str, bool)]) {
    let all = members
        .iter()
        .map(|(tag, field, required)| {
            Member::Field(FieldRef {
                tag: *tag,
                name: (*field).into(),
                required: *required,
            })
        })
        .collect::<Vec<_>>();
    dict.add_message(MessageDef::new(msg_type, name, MessageCategory::App, all));
}

/// Adds `members` (tag, name, required) to message `msg_type`.
fn extend(dict: &mut Dictionary, msg_type: &str, members: &[(u32, &str, bool)]) {
    let Some(message) = dict.get_message(msg_type) else {
        return;
    };
    let mut all: Vec<Member> = message
        .members()
        .map(|m| match m {
            MemberRef::Field(f) => Member::Field(f.clone()),
            MemberRef::Group(g) => Member::Group(g.clone()),
            MemberRef::Component(c) => Member::Component(c.clone()),
        })
        .collect();
    for (tag, name, required) in members {
        all.push(Member::Field(FieldRef {
            tag: *tag,
            name: (*name).into(),
            required: *required,
        }));
    }
    let rebuilt = MessageDef::new(msg_type, message.name.clone(), message.category, all);
    dict.add_message(rebuilt);
}

/// The extended dictionary (12.2): `Dictionary::fix44()` cloned, with the
/// session extensions on the Logon and the order entry extensions on `8`
/// and `9`. `AccountSeq` is optional in the published file, though every
/// stored report carries it: an edge reject is not in the store and has
/// none (12.6), and a required field would make it invalid. The recovery,
/// liquidation extensions (`U1` to `U3`, the ADL fields on `8`) are
/// XM4-11b's (12.8); the definition extensions (`y`) are XM4-12's.
///
/// # Errors
///
/// The embedded FIX 4.4 dictionary failed to load.
pub fn xynthex_fix44() -> Result<Dictionary, ironfix_dictionary::DictionaryError> {
    let mut dict = Dictionary::fix44()?.clone();
    for (tag, name, ty) in [
        (
            CANCEL_ON_DISCONNECT,
            "CancelOnDisconnect",
            FieldType::Boolean,
        ),
        (CASH_DECIMALS, "CashDecimals", FieldType::Int),
        (XYZ_QUANTUM, "XyzQuantum", FieldType::Float),
        (ACCOUNT_SEQ, "AccountSeq", FieldType::SeqNum),
        (
            ACCOUNT_REPORT_REQ_ID,
            "AccountReportReqID",
            FieldType::String,
        ),
        (OWNER_SESSION, "OwnerSession", FieldType::Int),
        (FROM_ACCOUNT_SEQ, "FromAccountSeq", FieldType::SeqNum),
        (
            ACCOUNT_REPORT_STATUS_TYPE,
            "AccountReportStatusType",
            FieldType::Int,
        ),
        (LATEST_ACCOUNT_SEQ, "LatestAccountSeq", FieldType::SeqNum),
        (LIQUIDATION_STATUS, "LiquidationStatus", FieldType::Int),
        (LIQUIDATION_OUTCOME, "LiquidationOutcome", FieldType::String),
        (ADL_LOTS, "AdlLots", FieldType::Qty),
        (ADL_POSITION, "AdlPosition", FieldType::Int),
        // A signed i128 of quanta: a string, so no client parses it into a
        // narrower integer.
        (ADL_CASH, "AdlCash", FieldType::String),
        (ADL_AT_MARK, "AdlAtMark", FieldType::Boolean),
        (MIN_PRICE_INCREMENT, "MinPriceIncrement", FieldType::Float),
        (LOT_SIZE, "LotSize", FieldType::Float),
        (MAX_TRADE_VOL, "MaxTradeVol", FieldType::Qty),
        (TRIGGER_SOURCE, "TriggerSource", FieldType::Int),
        (TRIGGER_DIRECTION, "TriggerDirection", FieldType::Int),
        // A `u64`: a string, so no client parses it into a narrower integer.
        (OCO_GROUP, "OcoGroup", FieldType::String),
    ] {
        dict.add_field(FieldDef::new(tag, name, ty));
    }
    extend(
        &mut dict,
        "A",
        &[
            (CANCEL_ON_DISCONNECT, "CancelOnDisconnect", false),
            (CASH_DECIMALS, "CashDecimals", false),
            (XYZ_QUANTUM, "XyzQuantum", false),
        ],
    );
    // Issue #22: the `r` answering a mass cancel is a stored report too.
    for msg in ["8", "9", "r"] {
        extend(
            &mut dict,
            msg,
            &[
                (ACCOUNT_SEQ, "AccountSeq", false),
                (OWNER_SESSION, "OwnerSession", true),
                (ACCOUNT_REPORT_REQ_ID, "AccountReportReqID", false),
            ],
        );
    }
    // XM8-15b: the source a trigger watches, on the `D` and on its `8`.
    for msg in ["D", "8"] {
        extend(&mut dict, msg, &[(TRIGGER_SOURCE, "TriggerSource", false)]);
        // Issue #23: a trigger's OCO group, on the `D` and on its `8`.
        extend(&mut dict, msg, &[(OCO_GROUP, "OcoGroup", false)]);
    }
    extend(
        &mut dict,
        "8",
        &[(TRIGGER_DIRECTION, "TriggerDirection", false)],
    );
    // XM8-15b: a trigger's fire is `ExecType (150) = L` (triggered or
    // activated by system), a value FIX added after 4.4.
    if let Some(field) = dict.get_field(150).cloned()
        && let Some(mut values) = field.values.clone()
    {
        values.insert("L".into(), "TRIGGERED_OR_ACTIVATED_BY_SYSTEM".into());
        dict.add_field(field.with_values(values));
    }
    extend(
        &mut dict,
        "8",
        &[
            (ADL_LOTS, "AdlLots", false),
            (ADL_POSITION, "AdlPosition", false),
            (ADL_CASH, "AdlCash", false),
            (ADL_AT_MARK, "AdlAtMark", false),
        ],
    );
    // 12.5: `Currency (15)` carries the quote asset's code, `USDC`, which
    // is not an ISO 4217 code: it is published as a string.
    if let Some(field) = dict.get_field(15).cloned() {
        dict.add_field(FieldDef {
            field_type: FieldType::String,
            values: None,
            ..field
        });
    }
    // 12.5: a refusing `y` names the S1 reason in `Text (58)`, which FIX
    // 4.4 has only inside the instrument group.
    extend(&mut dict, "y", &[(58, "Text", false)]);
    // 12.5: the tick, the lot and the largest order on each instrument of
    // a `y`.
    extend_group(
        &mut dict,
        "y",
        146,
        &[
            (MIN_PRICE_INCREMENT, "MinPriceIncrement"),
            (LOT_SIZE, "LotSize"),
            (MAX_TRADE_VOL, "MaxTradeVol"),
            // The instrument's status in every `y`.
            (326, "SecurityTradingStatus"),
        ],
    );
    // 12.8: recovery and liquidation reports, named in the enumerations
    // of `MsgType (35)` and `RefMsgType (372)` so the engine accepts them
    // and a `Reject` or `j` may name them.
    for tag in [35, 372] {
        if let Some(field) = dict.get_field(tag).cloned()
            && let Some(mut values) = field.values.clone()
        {
            for (code, name) in [
                ("U1", "ACCOUNT_REPORT_REQUEST"),
                ("U2", "ACCOUNT_REPORT_STATUS"),
                ("U3", "LIQUIDATION_REPORT"),
            ] {
                values.insert(code.into(), name.into());
            }
            dict.add_field(field.with_values(values));
        }
    }
    // 12.8: recovery and liquidation reports.
    add_message(
        &mut dict,
        "U1",
        "AccountReportRequest",
        &[
            (ACCOUNT_REPORT_REQ_ID, "AccountReportReqID", true),
            (FROM_ACCOUNT_SEQ, "FromAccountSeq", true),
        ],
    );
    add_message(
        &mut dict,
        "U2",
        "AccountReportStatus",
        &[
            (ACCOUNT_REPORT_REQ_ID, "AccountReportReqID", true),
            (ACCOUNT_REPORT_STATUS_TYPE, "AccountReportStatusType", true),
            (ACCOUNT_SEQ, "AccountSeq", true),
            (LATEST_ACCOUNT_SEQ, "LatestAccountSeq", false),
        ],
    );
    add_message(
        &mut dict,
        "U3",
        "LiquidationReport",
        &[
            (1, "Account", true),
            (LIQUIDATION_STATUS, "LiquidationStatus", true),
            (LIQUIDATION_OUTCOME, "LiquidationOutcome", false),
            (ACCOUNT_SEQ, "AccountSeq", true),
            (OWNER_SESSION, "OwnerSession", true),
            (60, "TransactTime", true),
            (ACCOUNT_REPORT_REQ_ID, "AccountReportReqID", false),
        ],
    );
    Ok(dict)
}

/// The dictionary as a QuickFIX XML file: the published
/// `dict/xynthex-fix44.xml` is this text.
#[must_use]
pub fn to_quickfix_xml(dict: &Dictionary) -> String {
    fn esc(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('\'', "&apos;")
            .replace('"', "&quot;")
    }
    fn yn(b: bool) -> &'static str {
        if b { "Y" } else { "N" }
    }
    fn members<'a>(
        out: &mut String,
        dict: &Dictionary,
        indent: usize,
        items: impl Iterator<Item = MemberRef<'a>>,
    ) {
        let pad = " ".repeat(indent);
        for m in items {
            match m {
                MemberRef::Field(f) => {
                    let name = dict
                        .get_field(f.tag)
                        .map_or(f.name.as_str(), |d| d.name.as_str());
                    out.push_str(&format!(
                        "{pad}<field name='{}' required='{}'/>\n",
                        esc(name),
                        yn(f.required)
                    ));
                }
                MemberRef::Component(c) => out.push_str(&format!(
                    "{pad}<component name='{}' required='{}'/>\n",
                    esc(&c.name),
                    yn(c.required)
                )),
                MemberRef::Group(g) => {
                    let name = dict
                        .get_field(g.count_tag)
                        .map_or(g.name.as_str(), |d| d.name.as_str());
                    out.push_str(&format!(
                        "{pad}<group name='{}' required='{}'>\n",
                        esc(name),
                        yn(g.required)
                    ));
                    members(out, dict, indent + 2, g.members());
                    out.push_str(&format!("{pad}</group>\n"));
                }
            }
        }
    }
    let mut out = String::from("<fix type='FIX' major='4' minor='4' servicepack='0'>\n <header>\n");
    for f in &dict.header {
        out.push_str(&format!(
            "  <field name='{}' required='{}'/>\n",
            esc(&f.name),
            yn(f.required)
        ));
    }
    for g in &dict.header_groups {
        out.push_str(&format!(
            "  <group name='{}' required='{}'>\n",
            esc(&g.name),
            yn(g.required)
        ));
        members(&mut out, dict, 4, g.members());
        out.push_str("  </group>\n");
    }
    out.push_str(" </header>\n <trailer>\n");
    for f in &dict.trailer {
        out.push_str(&format!(
            "  <field name='{}' required='{}'/>\n",
            esc(&f.name),
            yn(f.required)
        ));
    }
    out.push_str(" </trailer>\n <messages>\n");
    let mut messages: Vec<&MessageDef> = dict.messages().collect();
    messages.sort_by(|a, b| a.msg_type.cmp(&b.msg_type));
    for m in messages {
        let cat = match m.category {
            MessageCategory::Admin => "admin",
            MessageCategory::App => "app",
        };
        out.push_str(&format!(
            "  <message name='{}' msgtype='{}' msgcat='{cat}'>\n",
            esc(&m.name),
            esc(&m.msg_type)
        ));
        members(&mut out, dict, 4, m.members());
        out.push_str("  </message>\n");
    }
    out.push_str(" </messages>\n <components>\n");
    let mut components: Vec<_> = dict.components().collect();
    components.sort_by(|a, b| a.name.cmp(&b.name));
    for c in components {
        out.push_str(&format!("  <component name='{}'>\n", esc(&c.name)));
        members(&mut out, dict, 4, c.members());
        out.push_str("  </component>\n");
    }
    out.push_str(" </components>\n <fields>\n");
    let mut fields: Vec<_> = dict.fields().collect();
    fields.sort_by_key(|f| f.tag);
    for f in fields {
        let ty = match f.field_type {
            FieldType::Reserved => "RESERVED100PLUS".to_owned(),
            other => format!("{other:?}").to_uppercase(),
        };
        let values = f.values.as_ref().filter(|v| !v.is_empty());
        match values {
            None => out.push_str(&format!(
                "  <field number='{}' name='{}' type='{ty}'/>\n",
                f.tag,
                esc(&f.name)
            )),
            Some(values) => {
                out.push_str(&format!(
                    "  <field number='{}' name='{}' type='{ty}'>\n",
                    f.tag,
                    esc(&f.name)
                ));
                let mut v: Vec<_> = values.iter().collect();
                v.sort();
                for (e, d) in v {
                    out.push_str(&format!(
                        "   <value enum='{}' description='{}'/>\n",
                        esc(e),
                        esc(d)
                    ));
                }
                out.push_str("  </field>\n");
            }
        }
    }
    out.push_str(" </fields>\n</fix>\n");
    out
}
