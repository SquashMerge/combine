//! Protocol version 35: a column whose changed values the app marks.

use combine_protocol::*;
use serde_json::json;

#[test]
fn the_field_is_there_only_when_it_is_true() {
    let column = |highlight| ResultColumn {
        id: "state".to_owned(),
        label: "State".to_owned(),
        kind: ColumnKind::State,
        highlight,
    };
    let without = json!({ "id": "state", "label": "State", "type": "state" });
    let mut with = without.clone();
    with["highlight"] = json!(true);
    assert_eq!(serde_json::to_value(column(false)).unwrap(), without);
    assert_eq!(serde_json::to_value(column(true)).unwrap(), with);
    let read = |value| serde_json::from_value::<ResultColumn>(value);
    assert_eq!(read(without.clone()).unwrap(), column(false));
    assert_eq!(read(with.clone()).unwrap(), column(true));
    with["highlight"] = json!(false);
    assert_eq!(read(with.clone()).unwrap(), column(false));
    for bad in [json!(1), json!("true"), json!(null)] {
        with["highlight"] = bad;
        assert!(read(with.clone()).is_err(), "{with}");
    }
}
