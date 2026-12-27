//! `#[derive(ScribeModel)]` language-level API: every case asserting
//! bytes also asserts byte-equality against the equivalent hand-built
//! `define_model` schema.
#![cfg(feature = "derive")]

use std::sync::Arc;

use streamscribe::guid::ScribeGuid;
use streamscribe::model::{define_model, deserialize, serialize};
use streamscribe::types::*;
use streamscribe::ScribeModel;

// ------------------------------------------------------------------ simple

#[derive(ScribeModel, Debug, PartialEq)]
#[scribe(name = "Player")]
pub struct Player {
    #[scribe(order = 0)]
    pub id: i32,
    #[scribe(order = 1)]
    pub name: String,
    #[scribe(order = 2)]
    pub scores: Vec<i32>,
}

#[test]
fn simple_round_trip_matches_define_model() {
    let p = Player {
        id: 42,
        name: "Nova".to_string(),
        scores: vec![7, 9],
    };
    let bytes = p.to_bytes().unwrap();

    let def = define_model(ModelDef::new(
        "Player",
        vec![
            FieldDef::new("id", 0, TypeOptions::scalar(ScalarType::Int32)),
            FieldDef::new("name", 1, TypeOptions::string()),
            FieldDef::new(
                "scores",
                2,
                TypeOptions::array(TypeOptions::scalar(ScalarType::Int32)),
            ),
        ],
    ))
    .unwrap();
    let expected = serialize(
        &def,
        &row(vec![
            ("id", Value::Int(42)),
            ("name", Value::Str("Nova".to_string())),
            ("scores", Value::List(vec![Value::Int(7), Value::Int(9)])),
        ]),
    )
    .unwrap();
    assert_eq!(bytes, expected);
    assert_eq!(Player::model_def().name, "Player");
    assert_eq!(Player::from_bytes(&bytes).unwrap(), p);
}

#[test]
fn missing_field_is_a_clear_error() {
    let err = Player::from_row(&vec![]).unwrap_err();
    assert!(err.message().contains("missing field 'id'"), "{}", err.message());
}

// ------------------------------------------------------- nested and enum

#[derive(ScribeModel, Debug, PartialEq)]
pub struct Vec2 {
    #[scribe(order = 0)]
    pub x: i32,
    #[scribe(order = 1)]
    pub y: i32,
}

#[derive(ScribeModel, Debug, PartialEq, Eq, Clone, Copy)]
pub enum Mode {
    Off,
    Fast = 5,
}

#[derive(ScribeModel, Debug, PartialEq)]
pub struct ModePacket {
    #[scribe(order = 0, type = "enum")]
    pub mode: Mode,
    #[scribe(order = 1, when = "mode == Fast")]
    pub extra: String,
    #[scribe(order = 2)]
    pub path: Vec<Vec2>,
}

#[test]
fn enum_helpers_round_trip() {
    assert_eq!(Mode::Fast.to_scribe_value(), Value::Int(5));
    assert_eq!(Mode::Off.to_scribe_value(), Value::Int(0));
    assert_eq!(Mode::from_scribe_value(&Value::Int(5)).unwrap(), Mode::Fast);
    let def = Mode::scribe_enum_def();
    assert_eq!(def.name, "Mode");
    assert_eq!(def.values.get("Fast"), Some(&5i128));
    assert_eq!(def.values.get("Off"), Some(&0i128));
}

#[test]
fn nested_enum_when_and_model_list_match_define_model() {
    let p = ModePacket {
        mode: Mode::Fast,
        extra: "boost".to_string(),
        path: vec![Vec2 { x: 1, y: -2 }, Vec2 { x: 3, y: 4 }],
    };
    let bytes = p.to_bytes().unwrap();

    let mut mode_def = EnumDef::new("Mode", ScalarType::Int32);
    mode_def.values.insert("Off".to_string(), 0);
    mode_def.values.insert("Fast".to_string(), 5);
    let vec_def = define_model(ModelDef::new(
        "Vec2",
        vec![
            FieldDef::new("x", 0, TypeOptions::scalar(ScalarType::Int32)),
            FieldDef::new("y", 1, TypeOptions::scalar(ScalarType::Int32)),
        ],
    ))
    .unwrap();
    let def = define_model(ModelDef::new(
        "ModePacket",
        vec![
            FieldDef::new("mode", 0, TypeOptions::enum_def(Arc::new(mode_def))),
            FieldDef::new("extra", 1, TypeOptions::string()).with_when("mode == Fast"),
            FieldDef::new(
                "path",
                2,
                TypeOptions::array(TypeOptions::model(Arc::new(vec_def))),
            ),
        ],
    ))
    .unwrap();
    let expected = serialize(
        &def,
        &row(vec![
            ("mode", Value::Int(5)),
            ("extra", Value::Str("boost".to_string())),
            (
                "path",
                Value::List(vec![
                    Value::Model(row(vec![("x", Value::Int(1)), ("y", Value::Int(-2))])),
                    Value::Model(row(vec![("x", Value::Int(3)), ("y", Value::Int(4))])),
                ]),
            ),
        ]),
    )
    .unwrap();
    assert_eq!(bytes, expected);
    assert_eq!(ModePacket::from_bytes(&bytes).unwrap(), p);

    let off = ModePacket {
        mode: Mode::Off,
        extra: "ignored".to_string(),
        path: vec![],
    };
    let back = ModePacket::from_bytes(&off.to_bytes().unwrap()).unwrap();
    assert_eq!(back.mode, Mode::Off);
    assert_eq!(back.extra, "");
}

// ------------------------------------------- bits/count_from/pad/optional

#[derive(ScribeModel, Debug, PartialEq)]
pub struct BitsPacket {
    #[scribe(order = 0, bit_width = 2)]
    pub kind: i32,
    #[scribe(order = 0, bit_offset = 2, bit_width = 3)]
    pub flags: i32,
    #[scribe(order = 1)]
    pub count: i32,
    #[scribe(order = 2, count_from = "count")]
    pub items: Vec<i32>,
    #[scribe(order = 3, pad_after = 2)]
    pub tail: i32,
    #[scribe(order = 4)]
    pub note: Option<String>,
}

fn bits_packet_def(with_note: bool) -> ModelDef {
    let mut fields = vec![
        FieldDef::new("kind", 0, TypeOptions::scalar(ScalarType::Int32)).with_bits(0, 2),
        FieldDef::new("flags", 0, TypeOptions::scalar(ScalarType::Int32)).with_bits(2, 3),
        FieldDef::new("count", 1, TypeOptions::scalar(ScalarType::Int32)),
        FieldDef::new(
            "items",
            2,
            TypeOptions::array(TypeOptions::scalar(ScalarType::Int32)),
        )
        .with_count_from("count"),
        FieldDef::new("tail", 3, TypeOptions::scalar(ScalarType::Int32)).with_pad_after(2),
    ];
    if with_note {
        fields.push(FieldDef::new("note", 4, TypeOptions::string()).with_optional(true));
    }
    define_model(ModelDef::new("BitsPacket", fields)).unwrap()
}

#[test]
fn bits_count_from_pad_and_optional_match_define_model() {
    let p = BitsPacket {
        kind: -1,
        flags: -2,
        count: 3,
        items: vec![10, 20, 30],
        tail: 77,
        note: Some("hi".to_string()),
    };
    let bytes = p.to_bytes().unwrap();
    let expected = serialize(
        &bits_packet_def(true),
        &row(vec![
            ("kind", Value::Int(-1)),
            ("flags", Value::Int(-2)),
            ("count", Value::Int(3)),
            (
                "items",
                Value::List(vec![Value::Int(10), Value::Int(20), Value::Int(30)]),
            ),
            ("tail", Value::Int(77)),
            ("note", Value::Str("hi".to_string())),
        ]),
    )
    .unwrap();
    assert_eq!(bytes, expected);
    assert_eq!(BitsPacket::from_bytes(&bytes).unwrap(), p);

    // Old-format bytes without the trailing optional -> the reader fills
    // the type default (""), so the Option reads back present-with-default
    // rather than None (absence is indistinguishable after default
    // filling — same semantics in every port).
    let prefix = serialize(
        &bits_packet_def(false),
        &row(vec![
            ("kind", Value::Int(1)),
            ("flags", Value::Int(1)),
            ("count", Value::Int(1)),
            ("items", Value::List(vec![Value::Int(9)])),
            ("tail", Value::Int(3)),
        ]),
    )
    .unwrap();
    let old = BitsPacket::from_bytes(&prefix).unwrap();
    assert_eq!(old.note, Some(String::new()));
    assert_eq!(old.items, vec![9]);
}

// ------------------------------------------------------------- union interop

#[derive(ScribeModel, Debug, PartialEq)]
pub struct Circle {
    #[scribe(order = 0)]
    pub radius: i32,
}

#[derive(ScribeModel, Debug, PartialEq)]
pub struct Rect {
    #[scribe(order = 0)]
    pub w: i32,
    #[scribe(order = 1)]
    pub h: i32,
}

#[test]
fn union_of_derived_cases_via_manual_union_def() {
    let shape_def = UnionDef::new(
        "Shape",
        vec![
            (1, Circle::model_def()),
            (2, Rect::model_def()),
        ],
    );
    let drawing = define_model(ModelDef::new(
        "Drawing",
        vec![
            FieldDef::new("shape", 0, TypeOptions::union(Arc::new(shape_def))),
            FieldDef::new("label", 1, TypeOptions::string()),
        ],
    ))
    .unwrap();

    let circle = Circle { radius: 3 };
    let bytes = serialize(
        &drawing,
        &row(vec![
            (
                "shape",
                Value::Union {
                    tag: 1,
                    value: Box::new(circle.to_row()),
                },
            ),
            ("label", Value::Str("unit".to_string())),
        ]),
    )
    .unwrap();
    let back = deserialize(&drawing, &bytes).unwrap();
    match row_get(&back, "shape") {
        Some(Value::Union { tag: 1, value }) => {
            assert_eq!(Circle::from_row(value).unwrap(), circle);
        }
        other => panic!("unexpected shape value: {:?}", other),
    }
}

// ---------------------------------------------------------------- misc types

#[derive(ScribeModel, Debug, PartialEq)]
pub struct Misc {
    #[scribe(order = 0)]
    pub big: u64,
    #[scribe(order = 1)]
    pub ratio: f32,
    #[scribe(order = 2)]
    pub guid: ScribeGuid,
    #[scribe(order = 3)]
    pub blob: Vec<u8>,
    #[scribe(order = 4, type = "datetime")]
    pub created_ticks: i64,
    #[scribe(order = 5)]
    pub ch: char,
    #[scribe(order = 6)]
    pub pair: [i32; 2],
}

#[test]
fn misc_types_round_trip() {
    let m = Misc {
        big: u64::MAX,
        ratio: 1.5,
        guid: ScribeGuid([7u8; 16]),
        blob: vec![1, 2, 3],
        created_ticks: 637_000_000_000_000_000,
        ch: 'a',
        pair: [3, -4],
    };
    let back = Misc::from_bytes(&m.to_bytes().unwrap()).unwrap();
    assert_eq!(back, m);
}

// ------------------------------------------------- Cow + transparent + union

#[derive(ScribeModel, Debug, PartialEq)]
#[scribe(name = "Borrowed")]
pub struct Borrowed {
    #[scribe(order = 0)]
    pub label: std::borrow::Cow<'static, str>,
    #[scribe(order = 1)]
    pub raw: std::borrow::Cow<'static, [u8]>,
    #[scribe(order = 2)]
    pub tags: Vec<std::borrow::Cow<'static, str>>,
}

#[test]
fn cow_fields_round_trip() {
    let b = Borrowed {
        label: std::borrow::Cow::Borrowed("hello"),
        raw: std::borrow::Cow::Borrowed(&[1, 2, 3][..]),
        tags: vec![std::borrow::Cow::Borrowed("a")],
    };
    let back = Borrowed::from_bytes(&b.to_bytes().unwrap()).unwrap();
    assert_eq!(&*back.label, "hello");
    assert_eq!(&*back.raw, &[1, 2, 3][..]);
    assert_eq!(back.tags.len(), 1);
    assert_eq!(back.tags[0], "a");
}

#[derive(ScribeModel, Debug, PartialEq, Eq, Clone, Copy)]
#[scribe(transparent)]
pub struct UserId(pub u32);

#[derive(ScribeModel, Debug, PartialEq)]
#[scribe(name = "Account")]
pub struct Account {
    #[scribe(order = 0, transparent)]
    pub owner: UserId,
    #[scribe(order = 1)]
    pub balance: i64,
}

#[test]
fn transparent_newtype_matches_plain_field() {
    let a = Account {
        owner: UserId(42),
        balance: -5,
    };
    let bytes = a.to_bytes().unwrap();
    let back = Account::from_bytes(&bytes).unwrap();
    assert_eq!(back, a);

    let def = define_model(ModelDef::new(
        "Account",
        vec![
            FieldDef::new("owner", 0, TypeOptions::scalar(ScalarType::UInt32)),
            FieldDef::new("balance", 1, TypeOptions::scalar(ScalarType::Int64)),
        ],
    ))
    .unwrap();
    let expected = serialize(
        &def,
        &row(vec![
            ("owner", Value::UInt(42)),
            ("balance", Value::Int(-5)),
        ]),
    )
    .unwrap();
    assert_eq!(bytes, expected);
}

#[derive(ScribeModel, Debug, PartialEq)]
#[scribe(name = "Circle")]
pub struct Disc {
    #[scribe(order = 0)]
    pub radius: f64,
}

#[derive(ScribeModel, Debug, PartialEq)]
#[scribe(name = "Square")]
pub struct Square {
    #[scribe(order = 0)]
    pub side: f64,
}

#[derive(ScribeModel, Debug, PartialEq)]
#[scribe(name = "Shape")]
pub enum Shape {
    #[scribe(tag = 1)]
    Circle(Disc),
    #[scribe(tag = 2)]
    Square(Square),
}

#[derive(ScribeModel, Debug, PartialEq)]
#[scribe(name = "Drawing")]
pub struct Drawing {
    #[scribe(order = 0, type = "union")]
    pub shape: Shape,
    #[scribe(order = 1)]
    pub title: String,
}

#[test]
fn derived_union_round_trip_matches_union_codec() {
    let d = Drawing {
        shape: Shape::Circle(Disc { radius: 2.5 }),
        title: "t".to_string(),
    };
    let bytes = d.to_bytes().unwrap();
    let back = Drawing::from_bytes(&bytes).unwrap();
    assert_eq!(back, d);

    // Byte-equality against the hand-built union schema.
    let manual = serialize(
        &define_model(ModelDef::new(
            "Drawing",
            vec![
                FieldDef::new(
                    "shape",
                    0,
                    TypeOptions::union(Arc::new(UnionDef::new(
                        "Shape",
                        vec![
                            (1, Disc::model_def()),
                            (2, Square::model_def()),
                        ],
                    ))),
                ),
                FieldDef::new("title", 1, TypeOptions::string()),
            ],
        ))
        .unwrap(),
        &row(vec![
            (
                "shape",
                Value::Union {
                    tag: 1,
                    value: Box::new(row(vec![("radius", Value::Float(2.5))])),
                },
            ),
            ("title", Value::Str("t".to_string())),
        ]),
    )
    .unwrap();
    assert_eq!(bytes, manual);
}
