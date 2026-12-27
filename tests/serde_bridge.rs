//! Serde bridge (feature `serde`): derived models serialize through
//! serde (here: JSON via serde_json) with the same shapes as the row
//! codec, and binary bytes are unchanged.
#![cfg(all(feature = "derive", feature = "serde"))]

use streamscribe::serde_bridge::{ScribeModelRef, ScribeModelValue};
use streamscribe::ScribeModel;

#[derive(ScribeModel, Debug, PartialEq)]
#[scribe(name = "Player")]
pub struct Player {
    #[scribe(order = 0)]
    pub id: u32,
    #[scribe(order = 1)]
    pub name: String,
    #[scribe(order = 2)]
    pub score: i64,
    #[scribe(order = 3)]
    pub tags: Vec<String>,
    #[scribe(order = 4)]
    pub blob: Vec<u8>,
}

#[test]
fn serde_json_round_trip() {
    let p = Player {
        id: 7,
        name: "Ada".to_string(),
        score: -3,
        tags: vec!["a".to_string()],
        blob: vec![1, 2],
    };
    let json = serde_json::to_string(&ScribeModelRef(&p)).unwrap();
    let back: ScribeModelValue<Player> = serde_json::from_str(&json).unwrap();
    let back = back.0;
    assert_eq!(back, p);
    // The binary wire form is unaffected by the serde bridge.
    assert_eq!(back.to_bytes().unwrap(), p.to_bytes().unwrap());
}

#[test]
fn serde_missing_field_errors() {
    let err = serde_json::from_str::<ScribeModelValue<Player>>(r#"{"id":1,"name":"x"}"#);
    assert!(err.is_err());
}
