//! Golden-vector tests: decode the frozen .NET wire vectors in
//! `testdata/golden/` (copied byte-exact from the StreamScribe repo — the
//! source of truth for the wire format) and re-encode them byte-identically.
//! Transliterated from the TypeScript port's golden suite; where the Rust API
//! differs (buffer-oriented framing instead of async streams, `Result`
//! inspect, strict `read_exactly_into`), the assertions follow the Rust shape.

use std::path::PathBuf;
use std::sync::Arc;

use streamscribe::bitpack::*;
use streamscribe::bitwise::*;
use streamscribe::chunks::generate_chunks;
use streamscribe::converters::{crc32_converter, lz4_converter, register_converter};
use streamscribe::crc32::{crc32, crc32c};
use streamscribe::debug::{
    baselines_match, dump_baseline, inspect, inspect_entries, verify_baseline,
};
use streamscribe::decimal::ScribeDecimal;
use streamscribe::float16::{f16_bits_to_f32, f32_to_f16_bits, f64_to_f16_bits};
use streamscribe::framing::{
    compress_frame_payload, decompress_frame_payload, read_all_fields, read_message_frame, read_message,
    scan_frames, scan_tagged_fields, write_all_fields, write_message_frame, write_message, write_tagged,
    write_tagged_with_options, ScribeFrameCompression, ScribeFrameLengthPrefix, ScribeFramingOptions, ScribeTaggedField,
    TaggedOptions,
};
use streamscribe::guid::ScribeGuid;
use streamscribe::json::{deserialize_json, deserialize_json_union, serialize_json, serialize_json_union};
use streamscribe::layout::{dump_layout, ensure_compatible, fingerprint, layout_hash, LayoutTarget};
use streamscribe::lz4::{decode_lz4_block, encode_lz4_block};
use streamscribe::model::{
    define_model, deserialize, read_object, serialize, serialized_size, write_object,
};
use streamscribe::pointer::InteractivePointer;
use streamscribe::reader::WireReader;
use streamscribe::schema::{
    to_csharp, to_dart, to_go, to_go_model, to_json_schema, to_kotlin, to_proto, to_python,
    to_python_model, to_rust, to_type_script, to_type_script_model,
};
use streamscribe::stream::{
    create_mutable_stream, create_stream_builder, ImmutableStream, MutableStream, StreamBuilder,
};
use streamscribe::typed::{read_typed, write_typed, TypedEnv};
use streamscribe::writer::WireWriter;
use streamscribe::{
    CodecContext, CollectionKind, ScribeConverter, ConverterContext, Endian, EnumDef, FieldDef,
    IntFormat, ScribeLengthPrefix, ModelDef, Result, ScalarType, ScribeError, ScribeOptions, TypeOptions,
    UnionDef, Value,
};
use streamscribe::{row, row_get, Row};

fn vector(name: &str) -> Vec<u8> {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("testdata/golden");
    path.push(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("golden vector {}: {e}", path.display()))
}

fn int_of(r: &Row, name: &str) -> i128 {
    streamscribe::primitives::value_to_i128(row_get(r, name).expect(name)).expect(name)
}

fn bytes_of(r: &Row, name: &str) -> Vec<u8> {
    match row_get(r, name).expect(name) {
        Value::Bytes(b) => b.clone(),
        other => panic!("{name}: expected Bytes, got {other:?}"),
    }
}

fn str_of(r: &Row, name: &str) -> String {
    match row_get(r, name).expect(name) {
        Value::Str(s) => s.clone(),
        other => panic!("{name}: expected Str, got {other:?}"),
    }
}

fn expect_err_contains<T>(r: Result<T>, needle: &str) {
    match r {
        Ok(_) => panic!("expected error containing '{needle}'"),
        Err(e) => assert!(e.message().contains(needle), "error '{}' should contain '{needle}'", e.message()),
    }
}

// ---------------------------------------------------------------------------
// Golden models (mirror the .NET WireVectors definitions)
// ---------------------------------------------------------------------------

fn s(scalar: ScalarType) -> TypeOptions {
    TypeOptions::scalar(scalar)
}

fn golden_primitives() -> ModelDef {
    define_model(ModelDef::new("GoldenPrimitives", vec![
        FieldDef::new("A", 0, s(ScalarType::Int32)),
        FieldDef::new("B", 1, s(ScalarType::UInt16).with_endian(Endian::Big)),
        FieldDef::new("C", 2, s(ScalarType::UInt32).with_format(IntFormat::VarUInt32)),
        FieldDef::new("D", 3, s(ScalarType::Int32).with_format(IntFormat::Int24)),
        FieldDef::new("E", 4, TypeOptions::string()),
        FieldDef::new("F", 5, s(ScalarType::Bool)),
    ])).unwrap()
}

fn primitives_row() -> Row {
    row(vec![
        ("A", Value::Int(0x0102_0304)),
        ("B", Value::UInt(0x0506)),
        ("C", Value::UInt(300)),
        ("D", Value::Int(-1)),
        ("E", Value::Str("Hi".into())),
        ("F", Value::Bool(true)),
    ])
}

#[test]
fn g1_primitives() {
    let model = golden_primitives();
    let bytes = vector("G1_Primitives.bin");
    let value = deserialize(&model, &bytes).unwrap();
    assert_eq!(int_of(&value, "A"), 0x0102_0304);
    assert_eq!(int_of(&value, "B"), 0x0506);
    assert_eq!(int_of(&value, "C"), 300);
    assert_eq!(int_of(&value, "D"), -1);
    assert_eq!(str_of(&value, "E"), "Hi");
    assert_eq!(row_get(&value, "F"), Some(&Value::Bool(true)));
    assert_eq!(serialize(&model, &value).unwrap(), bytes);
}

fn golden_collections() -> ModelDef {
    define_model(ModelDef::new("GoldenCollections", vec![
        FieldDef::new("Numbers", 0, TypeOptions::array(s(ScalarType::Int32))),
        FieldDef::new("Words", 1, TypeOptions::array(TypeOptions::string()).with_prefix(ScribeLengthPrefix::U16)),
    ])).unwrap()
}

#[test]
fn g2_collections() {
    let model = golden_collections();
    let bytes = vector("G2_Collections.bin");
    let value = deserialize(&model, &bytes).unwrap();
    assert_eq!(
        row_get(&value, "Numbers"),
        Some(&Value::List(vec![Value::Int(1), Value::Int(2)]))
    );
    assert_eq!(
        row_get(&value, "Words"),
        Some(&Value::List(vec![Value::Str("a".into()), Value::Str("bc".into())]))
    );
    assert_eq!(serialize(&model, &value).unwrap(), bytes);
}

fn golden_bits() -> ModelDef {
    define_model(ModelDef::new("GoldenBits", vec![
        FieldDef::new("Kind", 0, s(ScalarType::UInt32)).with_bits(0, 2),
        FieldDef::new("Flags", 0, s(ScalarType::UInt32)).with_bits(2, 3),
    ])).unwrap()
}

#[test]
fn g3_bits() {
    let model = golden_bits();
    let bytes = vector("G3_Bits.bin");
    let value = deserialize(&model, &bytes).unwrap();
    assert_eq!(int_of(&value, "Kind"), 3);
    assert_eq!(int_of(&value, "Flags"), 5);
    assert_eq!(serialize(&model, &value).unwrap(), bytes);
}

fn golden_framing() -> ModelDef {
    define_model(ModelDef::new("GoldenFraming", vec![
        FieldDef::new("Length", 0, s(ScalarType::UInt32)),
        FieldDef::new("Payload", 1, TypeOptions::bytes()).with_count_from("Length"),
        FieldDef::new("Tag", 2, TypeOptions::bytes().with_fixed_length(4)),
        FieldDef::new("Check", 3, s(ScalarType::UInt16)).with_pad_after(2),
    ])).unwrap()
}

#[test]
fn g4_framing() {
    let model = golden_framing();
    let bytes = vector("G4_Framing.bin");
    let value = deserialize(&model, &bytes).unwrap();
    assert_eq!(int_of(&value, "Length"), 3);
    assert_eq!(bytes_of(&value, "Payload"), vec![0xaa, 0xbb, 0xcc]);
    assert_eq!(bytes_of(&value, "Tag"), vec![0x01, 0x02, 0x00, 0x00]);
    assert_eq!(int_of(&value, "Check"), 0x1234);
    assert_eq!(serialize(&model, &value).unwrap(), bytes);
}

fn golden_crc() -> ModelDef {
    define_model(ModelDef::new("GoldenCrc", vec![
        FieldDef::new("Length", 0, s(ScalarType::UInt32)),
        FieldDef::new("Data", 1, TypeOptions::bytes()).with_count_from("Length"),
        FieldDef::new("Checksum", 2, s(ScalarType::UInt32).with_converter(crc32_converter())),
    ])).unwrap()
}

#[test]
fn g5_crc() {
    let model = golden_crc();
    let bytes = vector("G5_Crc.bin");
    let value = deserialize(&model, &bytes).unwrap();
    assert_eq!(int_of(&value, "Length"), 3);
    assert_eq!(bytes_of(&value, "Data"), vec![0x61, 0x62, 0x63]);
    assert_eq!(serialize(&model, &value).unwrap(), bytes);
    let mut corrupted = bytes.clone();
    corrupted[5] ^= 0xff; // inside the "abc" payload (after the 4-byte length)
    expect_err_contains(deserialize(&model, &corrupted), "CRC32 mismatch");
}

fn golden_optional() -> ModelDef {
    define_model(ModelDef::new("GoldenOptional", vec![
        FieldDef::new("Name", 0, TypeOptions::string()),
        FieldDef::new("Level", 1, s(ScalarType::Int32)).with_optional(true),
    ])).unwrap()
}

#[test]
fn g6_optional() {
    let model = golden_optional();
    let full = vector("G6_OptionalFull.bin");
    let value = deserialize(&model, &full).unwrap();
    assert_eq!(str_of(&value, "Name"), "Z");
    assert_eq!(int_of(&value, "Level"), 7);
    assert_eq!(serialize(&model, &value).unwrap(), full);

    let short = deserialize(&model, &vector("G6_OptionalShort.bin")).unwrap();
    assert_eq!(str_of(&short, "Name"), "Z");
    assert_eq!(int_of(&short, "Level"), 0);
}

fn golden_when() -> ModelDef {
    define_model(ModelDef::new("GoldenWhen", vec![
        FieldDef::new("Armed", 0, s(ScalarType::Bool)),
        FieldDef::new("Yield", 1, s(ScalarType::Int32)).with_when("Armed"),
    ])).unwrap()
}

#[test]
fn g8_when() {
    let model = golden_when();
    let armed_bytes = vector("G8_WhenTrue.bin");
    let armed = deserialize(&model, &armed_bytes).unwrap();
    assert_eq!(row_get(&armed, "Armed"), Some(&Value::Bool(true)));
    assert_eq!(int_of(&armed, "Yield"), 42);
    assert_eq!(serialize(&model, &armed).unwrap(), armed_bytes);

    let disarmed_bytes = vector("G8_WhenFalse.bin");
    let disarmed = deserialize(&model, &disarmed_bytes).unwrap();
    assert_eq!(row_get(&disarmed, "Armed"), Some(&Value::Bool(false)));
    assert_eq!(int_of(&disarmed, "Yield"), 0);
    assert_eq!(serialize(&model, &disarmed).unwrap(), disarmed_bytes);
}

// ---------------------------------------------------------------------------
// Wire helper unit checks
// ---------------------------------------------------------------------------

#[test]
fn crc_check_values() {
    assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    assert_eq!(crc32c(b"123456789"), 0xe306_9283);
}

#[test]
fn varint_round_trips() {
    let mut w = WireWriter::new();
    w.write_var_uint32(300);
    w.write_var_uint32(0xffff_ffff);
    w.write_var_int32(-1);
    w.write_var_int32(123_456);
    let mut r = WireReader::new(&w.into_bytes());
    assert_eq!(r.read_var_uint32().unwrap(), 300);
    assert_eq!(r.read_var_uint32().unwrap(), 0xffff_ffff);
    assert_eq!(r.read_var_int32().unwrap(), -1);
    assert_eq!(r.read_var_int32().unwrap(), 123_456);
    assert!(r.at_end());
}

#[test]
fn seven_bit_minus_one_is_five_bytes() {
    let mut w = WireWriter::new();
    w.write_var_int32(-1);
    assert_eq!(w.into_bytes(), vec![0xff, 0xff, 0xff, 0xff, 0x0f]);
}

#[test]
fn int48_edges() {
    let mut w = WireWriter::new();
    w.write_int48(-(1i64 << 47), Endian::Little);
    w.write_uint48((1u64 << 48) - 1, Endian::Little);
    w.write_int48(123_456_789, Endian::Big);
    let mut r = WireReader::new(&w.into_bytes());
    assert_eq!(r.read_int48(Endian::Little).unwrap(), -(1i64 << 47));
    assert_eq!(r.read_uint48(Endian::Little).unwrap(), (1u64 << 48) - 1);
    assert_eq!(r.read_int48(Endian::Big).unwrap(), 123_456_789);
    // Direct writer truncates to 48 bits (range checks live in the typed path).
    let mut w2 = WireWriter::new();
    w2.write_int48((1i64 << 47) + 5, Endian::Little);
    assert_eq!(WireReader::new(&w2.into_bytes()).read_int48(Endian::Little).unwrap(), -(1i64 << 47) + 5);
}

#[test]
fn float16_round_trips() {
    for v in [0.0f32, 1.5, -2.0, 65504.0, 2f32.powi(-14), -2f32.powi(-24)] {
        assert_eq!(f16_bits_to_f32(f32_to_f16_bits(v)), v, "float16 {v}");
    }
    assert_eq!(f16_bits_to_f32(f32_to_f16_bits(f32::INFINITY)), f32::INFINITY);
    assert_eq!(f64_to_f16_bits(1.5), f32_to_f16_bits(1.5));
}

#[test]
fn guid_net_layout() {
    let guid = ScribeGuid::parse("00112233-4455-6677-8899-aabbccddeeff").unwrap();
    assert_eq!(
        guid.as_bytes().as_slice(),
        &[0x33, 0x22, 0x11, 0x00, 0x55, 0x44, 0x77, 0x66, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]
    );
    assert_eq!(format!("{guid}"), "00112233-4455-6677-8899-aabbccddeeff");
    assert_eq!(ScribeGuid::from_bytes(*guid.as_bytes()), guid);
}

#[test]
fn decimal_bits_strings() {
    for text in ["0", "1.5", "-123.4500", "79228162514264337593543950335", "0.001"] {
        let d = ScribeDecimal::parse(text).unwrap();
        assert_eq!(d.to_plain_string(), text);
        let (lo, mid, hi, flags) = d.to_bits();
        assert_eq!(ScribeDecimal::from_bits(lo, mid, hi, flags).to_plain_string(), text);
    }
    assert_eq!(ScribeDecimal::parse("1.5").unwrap().to_bits(), (15, 0, 0, 1 << 16));
}

#[test]
fn lz4_block_codec() {
    let payload = "the quick brown fox jumps over the lazy dog ".repeat(4);
    let block = encode_lz4_block(payload.as_bytes());
    assert_eq!(decode_lz4_block(&block, payload.len(), 1_000_000).unwrap(), payload.as_bytes());

    // Hand-built block: literals "ab", match offset 2 length 4, end token.
    let match_block = [0x20u8, 0x61, 0x62, 0x02, 0x00, 0x00];
    assert_eq!(decode_lz4_block(&match_block, 6, 1_000_000).unwrap(), b"ababab");

    assert!(decode_lz4_block(&[0x10, 0x61], 5, 1_000_000).is_err());

    let repetitive = vec![7u8; 10_000];
    let encoded = encode_lz4_block(&repetitive);
    assert!(encoded.len() < 100, "expected strong compression, got {}", encoded.len());
    assert_eq!(decode_lz4_block(&encoded, repetitive.len(), 1_000_000).unwrap(), repetitive);

    let mut semi = vec![0u8; 8192];
    for (i, b) in semi.iter_mut().enumerate() {
        *b = if i % 97 < 90 { ((i >> 3) & 0xff) as u8 } else { ((i * 31) & 0xff) as u8 };
    }
    let enc_semi = encode_lz4_block(&semi);
    assert!(enc_semi.len() < semi.len());
    assert_eq!(decode_lz4_block(&enc_semi, semi.len(), 1_000_000).unwrap(), semi);
    assert!(decode_lz4_block(&encode_lz4_block(&[]), 0, 1_000_000).unwrap().is_empty());
}

#[test]
fn lz4_converter_field_round_trips() {
    let model = define_model(ModelDef::new("Lz4Packet", vec![
        FieldDef::new("Blob", 0, TypeOptions::bytes().with_converter(lz4_converter())),
    ])).unwrap();
    let value = row(vec![("Blob", Value::Bytes(b"compressible compressible compressible".to_vec()))]);
    let back = deserialize(&model, &serialize(&model, &value).unwrap()).unwrap();
    assert_eq!(row_get(&back, "Blob"), row_get(&value, "Blob"));

    let empty = row(vec![("Blob", Value::Bytes(vec![]))]);
    let back = deserialize(&model, &serialize(&model, &empty).unwrap()).unwrap();
    assert_eq!(bytes_of(&back, "Blob"), Vec::<u8>::new());
}

#[test]
fn brotli_converter_without_codec_reports_clearly() {
    let model = define_model(ModelDef::new("BrotliPacket", vec![
        FieldDef::new("Data", 0, TypeOptions::bytes().with_converter(
            streamscribe::brotli::make_brotli_converter(1_000_000, None),
        )),
    ])).unwrap();
    let value = row(vec![("Data", Value::Bytes(b"compressible data ".repeat(20)))]);
    expect_err_contains(serialize(&model, &value), "codec");
}

// ---------------------------------------------------------------------------
// Framing + tagged
// ---------------------------------------------------------------------------

fn read_all_frames(bytes: &[u8], options: &ScribeFramingOptions) -> Result<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    let mut offset = 0;
    while offset < bytes.len() {
        let (payload, next) = read_message_frame(bytes, offset, options)?;
        out.push(payload);
        offset = next;
    }
    Ok(out)
}

#[test]
fn message_framing_round_trips() {
    let opts = ScribeFramingOptions::default();
    let mut bytes = write_message_frame(&[1, 2, 3], &opts).unwrap();
    bytes.extend(write_message_frame(b"second", &opts).unwrap());
    let frames = read_all_frames(&bytes, &opts).unwrap();
    assert_eq!(frames, vec![vec![1, 2, 3], b"second".to_vec()]);
    assert!(matches!(
        read_message_frame(&[5, 0, 0, 0, 1], 0, &opts),
        Err(ScribeError::TruncatedInput(_))
    ));
}

#[test]
fn framing_prefix_variants() {
    // U8: one-byte header.
    let opts8 = ScribeFramingOptions::default().with_prefix(ScribeFrameLengthPrefix::U8);
    let bytes = write_message_frame(&[1, 2, 3], &opts8).unwrap();
    assert_eq!(bytes, vec![3, 1, 2, 3]);
    assert_eq!(read_all_frames(&bytes, &opts8).unwrap(), vec![vec![1, 2, 3]]);
    assert!(write_message_frame(&vec![0u8; 300], &opts8).is_err());

    // U16 big-endian: 300-byte payload (header 0x01 0x2C); 70,000 overflows.
    let opts16 = ScribeFramingOptions::default()
        .with_prefix(ScribeFrameLengthPrefix::U16)
        .with_endian(Endian::Big);
    let payload300 = vec![7u8; 300];
    let b16 = write_message_frame(&payload300, &opts16).unwrap();
    assert_eq!(&b16[..2], &[0x01, 0x2c]);
    assert_eq!(read_all_frames(&b16, &opts16).unwrap(), vec![payload300]);
    assert!(write_message_frame(&vec![0u8; 70_000], &opts16).is_err());
}

#[test]
fn model_message_framing_round_trips() {
    let model = golden_primitives();
    let opts = ScribeFramingOptions::default();
    let row1 = row(vec![
        ("A", Value::Int(1)), ("B", Value::UInt(2)), ("C", Value::UInt(3)),
        ("D", Value::Int(4)), ("E", Value::Str("x".into())), ("F", Value::Bool(true)),
    ]);
    let bytes = write_message(&model, &row1, &opts).unwrap();
    let back = read_message(&model, &bytes, &opts).unwrap();
    assert_eq!(int_of(&back, "A"), 1);
    assert_eq!(str_of(&back, "E"), "x");
}

#[test]
fn lz4_compressed_frames() {
    let opts = ScribeFramingOptions::default().with_compression(ScribeFrameCompression::Lz4);
    let payload = b"compressible compressible compressible payload payload".to_vec();
    let mut bytes = write_message_frame(&payload, &opts).unwrap();
    bytes.extend(write_message_frame(&[], &opts).unwrap());
    let frames = read_all_frames(&bytes, &opts).unwrap();
    assert_eq!(frames, vec![payload.clone(), Vec::new()]);

    assert_eq!(compress_frame_payload(&[], 1_000_000).unwrap(), vec![0, 0]);
    assert_eq!(decompress_frame_payload(&[0, 0], 1_000_000).unwrap(), Vec::<u8>::new());
    assert!(decompress_frame_payload(&[0, 0, 9], 1_000_000).is_err());
    assert!(decompress_frame_payload(&compress_frame_payload(&payload, 1_000_000).unwrap(), 4).is_err());
}

#[test]
fn tagged_envelopes_sort_and_validate() {
    let bytes = write_tagged(&[(7, &[9u8][..]), (1, &[1u8, 2][..])]).unwrap();
    let opts = TaggedOptions::default();
    let all = read_all_fields(&bytes, &opts).unwrap();
    assert_eq!(all.iter().map(|f| f.tag).collect::<Vec<_>>(), vec![1, 7]);
    assert_eq!(all[0].payload, vec![1, 2]);
    assert_eq!(all[1].payload, vec![9]);

    expect_err_contains(write_tagged(&[(0, &[1u8][..])]), "reserved tag 0");
    let reserved = TaggedOptions { reserved_tags: vec![3], max_message_length: 0 };
    expect_err_contains(write_tagged_with_options(&[(3, &[1u8][..])], &reserved), "reserved");

    // Reserved tag seen on read is rejected too.
    let mut w = WireWriter::new();
    w.write_u32(1, Endian::Little);
    w.write_u32(1, Endian::Little);
    w.write_u8(0xaa);
    let read_reserved = TaggedOptions { reserved_tags: vec![1], max_message_length: 0 };
    expect_err_contains(read_all_fields(&w.into_bytes(), &read_reserved), "reserved");
}

#[test]
fn tagged_preservation_rewrites_in_order() {
    let bytes = write_tagged(&[(2, &[20u8][..]), (1, &[10u8, 11][..]), (9, &[90u8][..])]).unwrap();
    let opts = TaggedOptions::default();
    let fields = read_all_fields(&bytes, &opts).unwrap();
    assert_eq!(fields.iter().map(|f| f.tag).collect::<Vec<_>>(), vec![1, 2, 9]);
    assert_eq!(fields[0].payload, vec![10, 11]);

    let rewritten = write_all_fields(&fields, &opts).unwrap();
    let reread = read_all_fields(&rewritten, &opts).unwrap();
    assert_eq!(reread, fields);

    let changed = vec![
        ScribeTaggedField { tag: 1, payload: vec![10, 11] },
        ScribeTaggedField { tag: 2, payload: vec![21] },
    ];
    let rewritten = write_all_fields(&changed, &opts).unwrap();
    let back = read_all_fields(&rewritten, &opts).unwrap();
    assert_eq!(back[1].payload, vec![21]);

    let out_of_order = vec![
        ScribeTaggedField { tag: 2, payload: vec![] },
        ScribeTaggedField { tag: 1, payload: vec![] },
    ];
    assert!(write_all_fields(&out_of_order, &opts).is_err());
    assert!(write_all_fields(&[ScribeTaggedField { tag: 0, payload: vec![] }], &opts).is_err());
}

// ---------------------------------------------------------------------------
// Unions, when-enum, validation
// ---------------------------------------------------------------------------

fn shape_union() -> UnionDef {
    let circle = define_model(ModelDef::new("Circle", vec![
        FieldDef::new("Radius", 0, s(ScalarType::Float64)),
    ])).unwrap();
    let label = define_model(ModelDef::new("Label", vec![
        FieldDef::new("Text", 0, TypeOptions::string()),
    ])).unwrap();
    UnionDef::new("Shape", vec![(1, Arc::new(circle)), (2, Arc::new(label))])
}

#[test]
fn unions_round_trip_by_tag() {
    let shape = Arc::new(shape_union());
    let ty = TypeOptions::union(shape.clone());
    let env = TypedEnv { endian: Endian::Little, prefix: ScribeLengthPrefix::VarUInt32 };
    let ctx = CodecContext::new();
    let value = Value::Union {
        tag: 2,
        value: Box::new(row(vec![("Text", Value::Str("hi".into()))])),
    };
    let mut w = WireWriter::new();
    write_typed(&mut w, &ty, &value, env, &ctx, None, None).unwrap();
    let mut r = WireReader::new(&w.into_bytes());
    let back = read_typed(&mut r, &ty, env, &ctx, None, None).unwrap();
    match &back {
        Value::Union { tag, value } => {
            assert_eq!(*tag, 2);
            assert_eq!(str_of(value, "Text"), "hi");
        }
        other => panic!("expected Union, got {other:?}"),
    }
    let mut r9 = WireReader::new(&[9]);
    expect_err_contains(read_typed(&mut r9, &ty, env, &ctx, None, None), "Unknown union tag 9");
}

#[test]
fn when_with_enum_literal() {
    let mut mode = EnumDef::new("ModeKind", ScalarType::Int32);
    mode.values.insert("Off".into(), 0);
    mode.values.insert("On".into(), 1);
    let model = define_model(ModelDef::new("ModePacket", vec![
        FieldDef::new("Mode", 0, TypeOptions::enum_def(Arc::new(mode))),
        FieldDef::new("Extra", 1, TypeOptions::string()).with_when("Mode == On"),
    ])).unwrap();
    let on = serialize(&model, &row(vec![
        ("Mode", Value::Int(1)), ("Extra", Value::Str("yes".into())),
    ])).unwrap();
    let back = deserialize(&model, &on).unwrap();
    assert_eq!(int_of(&back, "Mode"), 1);
    assert_eq!(str_of(&back, "Extra"), "yes");

    let off = serialize(&model, &row(vec![
        ("Mode", Value::Int(0)), ("Extra", Value::Str("yes".into())),
    ])).unwrap();
    let back = deserialize(&model, &off).unwrap();
    assert_eq!(int_of(&back, "Mode"), 0);
    assert_eq!(str_of(&back, "Extra"), "");
}

#[test]
fn countfrom_mismatch_throws() {
    let model = golden_framing();
    let bad = row(vec![
        ("Length", Value::UInt(9)),
        ("Payload", Value::Bytes(vec![1])),
        ("Tag", Value::Bytes(vec![])),
        ("Check", Value::UInt(0)),
    ]);
    expect_err_contains(serialize(&model, &bad), "CountFrom");
}

#[test]
fn truncated_golden_throws_truncated() {
    let model = golden_primitives();
    let bytes = vector("G1_Primitives.bin");
    assert!(matches!(
        deserialize(&model, &bytes[..bytes.len() - 1]),
        Err(ScribeError::TruncatedInput(_))
    ));
    assert!(matches!(deserialize(&model, &[]), Err(ScribeError::TruncatedInput(_))));
}

#[test]
fn robustness_truncations_and_corruptions() {
    let cases: Vec<(&str, ModelDef)> = vec![
        ("G1_Primitives.bin", golden_primitives()),
        ("G2_Collections.bin", golden_collections()),
        ("G3_Bits.bin", golden_bits()),
        ("G4_Framing.bin", golden_framing()),
    ];
    for (file, model) in &cases {
        let bytes = vector(file);
        for len in 0..bytes.len() {
            match deserialize(model, &bytes[..len]) {
                Ok(_) => {}
                Err(ScribeError::Format(_)) | Err(ScribeError::TruncatedInput(_)) => {}
                Err(e) => panic!("{file} truncated@{len}: unexpected {e:?}"),
            }
        }
        for i in 0..bytes.len() {
            let mut copy = bytes.clone();
            copy[i] ^= 0xff;
            match deserialize(model, &copy) {
                Ok(_) => {}
                Err(ScribeError::Format(_)) | Err(ScribeError::TruncatedInput(_)) => {}
                Err(e) => panic!("{file} corrupt@{i}: unexpected {e:?}"),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Layout hash goldens + dump (exact .NET values from ScribeLayoutHashTests)
// ---------------------------------------------------------------------------

const HASH_NS: &str = "StreamScribe.Tests.Serialization.";

fn hash_primitives() -> ModelDef {
    ModelDef::new(format!("{HASH_NS}GoldenPrimitives"), vec![
        FieldDef::new("A", 0, s(ScalarType::Int32)),
        FieldDef::new("B", 1, s(ScalarType::UInt16).with_endian(Endian::Big)),
        FieldDef::new("C", 2, s(ScalarType::UInt32).with_format(IntFormat::VarUInt32)),
        FieldDef::new("D", 3, s(ScalarType::Int32).with_format(IntFormat::Int24)),
        FieldDef::new("E", 4, TypeOptions::string()),
        FieldDef::new("F", 5, s(ScalarType::Bool)),
    ])
}

fn hash_bits() -> ModelDef {
    ModelDef::new(format!("{HASH_NS}GoldenBits"), vec![
        FieldDef::new("Kind", 0, s(ScalarType::UInt32)).with_bits(0, 2),
        FieldDef::new("Flags", 0, s(ScalarType::UInt32)).with_bits(2, 3),
    ])
}

fn hash_framing() -> ModelDef {
    ModelDef::new(format!("{HASH_NS}GoldenFraming"), vec![
        FieldDef::new("Length", 0, s(ScalarType::UInt32)),
        FieldDef::new("Payload", 1, TypeOptions::bytes()).with_count_from("Length"),
        FieldDef::new("Tag", 2, TypeOptions::bytes().with_fixed_length(4)),
        FieldDef::new("Check", 3, s(ScalarType::UInt16)).with_pad_after(2),
    ])
}

fn hash_crc() -> ModelDef {
    ModelDef::new(format!("{HASH_NS}GoldenCrc"), vec![
        FieldDef::new("Length", 0, s(ScalarType::UInt32)),
        FieldDef::new("Data", 1, TypeOptions::bytes()).with_count_from("Length"),
        FieldDef::new("Checksum", 2, s(ScalarType::UInt32).with_converter(crc32_converter())),
    ])
}

fn hash_when() -> ModelDef {
    ModelDef::new(format!("{HASH_NS}GoldenWhen"), vec![
        FieldDef::new("Armed", 0, s(ScalarType::Bool)),
        FieldDef::new("Yield", 1, s(ScalarType::Int32)).with_when("Armed"),
    ])
}

fn hash_when_packet() -> ModelDef {
    ModelDef::new(format!("{HASH_NS}WhenPacket"), vec![
        FieldDef::new("HasPayload", 0, s(ScalarType::Bool)),
        FieldDef::new("Payload", 1, s(ScalarType::Int32)).with_when("HasPayload"),
        FieldDef::new("Trailer", 2, s(ScalarType::Byte)),
    ])
}

#[test]
fn layout_hash_goldens() {
    let target = |m: ModelDef| LayoutTarget::Model(m);
    assert_eq!(layout_hash(&target(hash_primitives())), "125efb6934e78486");
    assert_eq!(layout_hash(&target(hash_bits())), "563edc108ec328cd");
    assert_eq!(layout_hash(&target(hash_crc())), "4d80503106e2898a");
    assert_eq!(layout_hash(&target(hash_when())), "6256d2ecf581bd43");
    assert_eq!(layout_hash(&target(hash_when_packet())), "d94e10cfc6ccdcaa");
    assert_eq!(layout_hash(&target(hash_framing())), "ec201b9ca927f975");
    assert_eq!(fingerprint(&target(hash_bits())), layout_hash(&target(hash_bits())));
    assert_ne!(layout_hash(&target(hash_bits())), layout_hash(&target(hash_primitives())));
}

#[test]
fn dump_layout_describes() {
    let target = |m: ModelDef| LayoutTarget::Model(m);
    assert!(dump_layout(&target(hash_when())).contains("when Armed"));
    assert!(dump_layout(&target(hash_bits())).contains("bits 2+3 of 8 (Little)"));
    assert!(dump_layout(&target(hash_framing())).contains("count from Length"));
    assert!(dump_layout(&target(hash_framing())).contains("fixed 4"));
    assert!(dump_layout(&target(hash_crc()))
        .contains("converter StreamScribe.Serialization.ScribeCrc32Converter"));
    assert!(matches!(
        ensure_compatible(&target(hash_bits()), "0000000000000000"),
        Err(ScribeError::Handshake(_))
    ));
    ensure_compatible(&target(hash_bits()), &layout_hash(&target(hash_bits()))).unwrap();
}

#[test]
fn list_kind_hashes_differently() {
    let as_array = ModelDef::new("Bag", vec![
        FieldDef::new("Items", 0, TypeOptions::array(s(ScalarType::Int32))),
    ]);
    let mut list_ty = TypeOptions::array(s(ScalarType::Int32));
    list_ty.collection = CollectionKind::List;
    let as_list = ModelDef::new("Bag", vec![FieldDef::new("Items", 0, list_ty)]);
    assert_ne!(
        layout_hash(&LayoutTarget::Model(as_array.clone())),
        layout_hash(&LayoutTarget::Model(as_list.clone()))
    );
    assert_eq!(
        dump_layout(&LayoutTarget::Model(as_array)),
        dump_layout(&LayoutTarget::Model(as_list))
    );
}

// ---------------------------------------------------------------------------
// Schema export
// ---------------------------------------------------------------------------

fn schema_customer() -> ModelDef {
    ModelDef::new("SchemaCustomer", vec![
        FieldDef::new("Name", 0, TypeOptions::string()),
        FieldDef::new("Level", 1, s(ScalarType::Int32)).with_optional(true),
    ])
}

fn schema_order() -> ModelDef {
    let customer = Arc::new(schema_customer());
    define_model(ModelDef::new("SchemaOrder", vec![
        FieldDef::new("Id", 0, s(ScalarType::Int32)),
        FieldDef::new("Customer", 1, TypeOptions::model(customer)),
        FieldDef::new("Raw", 2, TypeOptions::bytes()).with_count_from("Id"),
        FieldDef::new("HasNote", 3, s(ScalarType::Bool)),
        FieldDef::new("Note", 4, TypeOptions::string()).with_when("HasNote"),
    ])).unwrap()
}

#[test]
fn schema_exports() {
    let order = LayoutTarget::Model(schema_order());
    let customer = LayoutTarget::Model(schema_customer());

    let schema = to_json_schema(&order);
    assert!(schema.contains("\"$schema\":\"https://json-schema.org/draft/2020-12/schema\""));
    assert!(schema.contains("\"title\":\"SchemaOrder\""));
    assert!(schema.contains("\"Id\":{\"type\":\"integer\"}"));
    assert!(schema.contains("\"Customer\":{\"$ref\":\"#/$defs/SchemaCustomer\"}"));
    assert!(schema.contains("\"Raw\":{\"type\":\"string\",\"contentEncoding\":\"base64\"}"));
    assert!(schema.contains("\"required\":[\"Id\",\"Customer\",\"Raw\",\"HasNote\"]"));
    assert!(schema.contains("\"$defs\":{\"SchemaCustomer\":{\"type\":\"object\""));
    assert!(to_json_schema(&customer).contains("\"required\":[\"Name\"]"));

    let ts = to_type_script(&order);
    assert!(ts.contains("export interface SchemaOrder {"));
    assert!(ts.contains("Id: number;"));
    assert!(ts.contains("Customer: SchemaCustomer;"));
    assert!(ts.contains("Raw: Uint8Array;"));
    assert!(ts.contains("HasNote: boolean;"));
    assert!(ts.contains("Note?: string;"));
    assert!(ts.contains("export interface SchemaCustomer {"));
    assert!(ts.contains("Level?: number;"));

    let py = to_python(&order);
    assert!(py.contains("class SchemaOrder:"));
    assert!(py.contains("Note: Optional[str]"));
    assert!(py.contains("Raw: bytes"));
    let go = to_go(&order);
    assert!(go.contains("type SchemaOrder struct {"));
    assert!(go.contains("Note *string"));
    let rust = to_rust(&order);
    assert!(rust.contains("pub struct SchemaOrder {"));
    assert!(rust.contains("pub Note: Option<String>,"));
    let dart = to_dart(&order);
    assert!(dart.contains("class SchemaOrder {"));
    assert!(dart.contains("final String? Note;"));
    assert!(dart.contains("factory SchemaOrder.fromJson"));
    let kotlin = to_kotlin(&order);
    assert!(kotlin.contains("data class SchemaOrder("));
    assert!(kotlin.contains("val Note: String? = null,"));

    let cs = to_csharp(&order);
    assert!(cs.contains("public sealed partial class SchemaOrder"));
    assert!(cs.contains("[ScribeField(0)] public int Id { get; set; }"));
    assert!(cs.contains("[ScribeField(2, CountFrom = nameof(Id))] public byte[] Raw { get; set; } = [];"));
    assert!(cs.contains("[ScribeField(1, Optional = true)] public int Level { get; set; }"));

    let styled = LayoutTarget::Model(define_model(ModelDef::new("Styled", vec![
        FieldDef::new("Amount", 0, s(ScalarType::Int32).with_format(IntFormat::VarUInt32)),
        FieldDef::new("Label", 1, TypeOptions::string()
            .with_prefix(ScribeLengthPrefix::U16)
            .with_encoding(streamscribe::ScribeTextEncoding::Latin1)),
    ])).unwrap());
    let styled_cs = to_csharp(&styled);
    assert!(styled_cs.contains("[ScribeField(0, Format = ScribeFormat.VarUInt32)] public int Amount { get; set; }"));
    assert!(styled_cs.contains("LengthPrefix = ScribeLengthPrefix.U16"));
    assert!(styled_cs.contains("TextEncoding = ScribeTextEncoding.Latin1"));

    let proto = to_proto(&order);
    assert!(proto.contains("syntax = \"proto3\";"));
    assert!(proto.contains("message SchemaOrder {"));
    assert!(proto.contains("int32 Id = 1;"));
    assert!(proto.contains("optional int32 Level = 2;"));
    assert!(proto.contains("string Note = 5; // present when HasNote"));

    let ts_model = to_type_script_model(&order);
    assert!(ts_model.contains("import { defineModel } from '@mar3ksoftware/streamscribe';"));
    assert!(ts_model.contains("export const SchemaCustomer = defineModel({"));
    assert!(ts_model.contains("{ name: 'Id', order: 0, type: 'int32' }"));
    assert!(ts_model.contains("{ name: 'Customer', order: 1, type: 'model', model: SchemaCustomer }"));
    assert!(ts_model.contains("{ name: 'Raw', order: 2, type: 'bytes', countFrom: 'Id' }"));
    assert!(ts_model.contains("{ name: 'Note', order: 4, type: 'string', when: 'HasNote' }"));
    assert!(ts_model.contains("{ name: 'Level', order: 1, type: 'int32', optional: true }"));
    assert!(ts_model.find("export const SchemaCustomer").unwrap()
        < ts_model.find("export const SchemaOrder").unwrap());

    let py_model = to_python_model(&order);
    assert!(py_model.contains("scribe_field, scribe_model"));
    assert!(py_model.contains("class SchemaOrder:"));
    assert!(py_model.contains("Id: int = scribe_field(order = 0)"));
    assert!(py_model.contains("Customer: SchemaCustomer = scribe_field(order = 1)"));
    assert!(py_model.contains("Raw: bytes = scribe_field(order = 2, count_from = \"Id\")"));
    assert!(py_model.contains("Note: Optional[str] = scribe_field(order = 4, when = \"HasNote\")"));

    let go_model = to_go_model(&order);
    assert!(go_model.contains("package schema"));
    assert!(go_model.contains("type SchemaOrder struct {"));
    assert!(go_model.contains("`scribe:\"2,countfrom=Id\"`"));
    assert!(go_model.contains("`scribe:\"4,when=HasNote\"`"));
}

// ---------------------------------------------------------------------------
// Named converters, baselines, inspect
// ---------------------------------------------------------------------------

struct AddOneConverter;

impl ScribeConverter for AddOneConverter {
    fn name(&self) -> &str {
        "test-suite/add-one"
    }
    fn write(&self, writer: &mut WireWriter, value: &Value, _ctx: &ConverterContext) -> Result<()> {
        let v = streamscribe::primitives::value_to_i64(value).unwrap_or(0);
        writer.write_u32((v + 1) as u32, Endian::Little);
        Ok(())
    }
    fn read(&self, reader: &mut WireReader, _ctx: &ConverterContext) -> Result<Value> {
        Ok(Value::Int(reader.read_u32(Endian::Little)? as i64 - 1))
    }
}

#[test]
fn named_converter_registry() {
    register_converter("test-suite/add-one", Arc::new(AddOneConverter), Some("int32".into())).unwrap();
    assert!(register_converter("test-suite/add-one", Arc::new(AddOneConverter), Some("int32".into())).is_err());

    let model = define_model(ModelDef::new("InlinePacket", vec![
        FieldDef::new("Id", 0, s(ScalarType::Int32)),
        FieldDef::new("Offset", 1, s(ScalarType::Int32).with_converter_name("test-suite/add-one")),
    ])).unwrap();
    let value = row(vec![("Id", Value::Int(1)), ("Offset", Value::Int(5))]);
    let back = deserialize(&model, &serialize(&model, &value).unwrap()).unwrap();
    assert_eq!(int_of(&back, "Id"), 1);
    assert_eq!(int_of(&back, "Offset"), 5);
    assert!(dump_layout(&LayoutTarget::Model(model.clone())).contains("inline converter 'test-suite/add-one'"));
    assert!(inspect(&LayoutTarget::Model(model.clone()), &serialize(&model, &value).unwrap())
        .unwrap()
        .contains(".Offset : inline converter 'test-suite/add-one' = 5"));

    let unknown = define_model(ModelDef::new("UnknownConvPacket", vec![
        FieldDef::new("X", 0, s(ScalarType::Int32).with_converter_name("test-suite/never-registered")),
    ])).unwrap();
    expect_err_contains(
        serialize(&unknown, &row(vec![("X", Value::Int(1))])),
        "unknown inline converter",
    );
    streamscribe::converters::clear_named_converters_for_tests();
}

fn baseline_doc() -> (ModelDef, UnionDef) {
    let circle = ModelDef::new("BaselineCircle", vec![
        FieldDef::new("Radius", 0, s(ScalarType::Float64)),
    ]);
    let square = ModelDef::new("BaselineSquare", vec![
        FieldDef::new("Side", 0, s(ScalarType::Float64)),
    ]);
    let shape = UnionDef::new("BaselineShape", vec![(1, Arc::new(circle)), (2, Arc::new(square))]);
    let shape_arc = Arc::new(shape.clone());
    let doc = ModelDef::new("BaselineDoc", vec![
        FieldDef::new("Title", 0, TypeOptions::string()),
        FieldDef::new("Shape", 1, TypeOptions::union(shape_arc)),
        FieldDef::new("Count", 2, s(ScalarType::UInt32)),
        FieldDef::new("Note", 3, TypeOptions::string()).with_optional(true),
    ]);
    (doc, shape)
}

#[test]
fn baseline_dump_and_verify() {
    let (doc, shape) = baseline_doc();
    let roots = vec![LayoutTarget::Model(doc.clone()), LayoutTarget::Union(shape.clone())];
    let baseline = dump_baseline(&roots);
    let expected = [
        "# StreamScribe wire baseline v1. Lines: 'Type.Member: Order' and 'Type#tag: Case'.",
        "# Regenerate with ScribeDebug.DumpBaseline() only for intentional protocol changes and review the diff.",
        "BaselineCircle.Radius: 0",
        "BaselineDoc.Title: 0",
        "BaselineDoc.Shape: 1",
        "BaselineDoc.Count: 2",
        "BaselineDoc.Note: 3",
        "BaselineShape#1: BaselineCircle",
        "BaselineShape#2: BaselineSquare",
        "BaselineSquare.Side: 0",
    ].join("\n");
    assert_eq!(baseline, expected);

    let reversed_roots = vec![LayoutTarget::Union(shape.clone()), LayoutTarget::Model(doc.clone())];
    assert_eq!(dump_baseline(&reversed_roots), baseline);
    verify_baseline(&baseline, &roots).unwrap();

    let mut no_title = doc.clone();
    no_title.fields.retain(|f| f.name != "Title");
    expect_err_contains(
        verify_baseline(&baseline, &[LayoutTarget::Model(no_title), LayoutTarget::Union(shape.clone())]),
        "was removed",
    );
    expect_err_contains(
        verify_baseline(
            &baseline.replace("BaselineDoc.Count: 2", "BaselineDoc.Count: 9"),
            &roots,
        ),
        "moved from order",
    );
    expect_err_contains(
        verify_baseline(&baseline.replace("BaselineDoc.Title: 0\n", ""), &roots),
        "new and required",
    );

    let mut doc_v2 = doc.clone();
    doc_v2.fields.push(FieldDef::new("Extra", 4, TypeOptions::string()).with_optional(true));
    verify_baseline(&baseline, &[LayoutTarget::Model(doc_v2), LayoutTarget::Union(shape.clone())]).unwrap();

    expect_err_contains(
        verify_baseline(
            &baseline.replace("BaselineShape#2: BaselineSquare", "BaselineShape#2: BaselineCircle"),
            &roots,
        ),
        "changed case set",
    );
    expect_err_contains(verify_baseline("this is not a baseline", &[LayoutTarget::Model(doc)]), "Malformed baseline");
}

#[test]
fn baselines_match_is_order_insensitive() {
    let (doc, shape) = baseline_doc();
    let roots = vec![LayoutTarget::Model(doc), LayoutTarget::Union(shape)];
    let baseline = dump_baseline(&roots);
    assert!(baselines_match(&baseline, &baseline).unwrap());
    let reversed: String = baseline.lines().rev().collect::<Vec<_>>().join("\n");
    assert!(baselines_match(&baseline, &reversed).unwrap());
    assert!(!baselines_match(
        &baseline,
        &baseline.replace("BaselineDoc.Count: 2", "BaselineDoc.Count: 3"),
    ).unwrap());
    expect_err_contains(baselines_match("nope", "also nope"), "Malformed baseline");
}

#[test]
fn inspect_text_dump() {
    let model = golden_primitives();
    let target = LayoutTarget::Model(model.clone());
    let bytes = serialize(&model, &primitives_row()).unwrap();
    let dump = inspect(&target, &bytes).unwrap();
    assert!(dump.contains(".A : Int32 (Little) = 16909060"), "{dump}");
    assert!(dump.contains(".B : UInt16 (Big) = 1286"));
    assert!(dump.contains(".E : string (Utf8, prefix VarUInt32) = \"Hi\""));
    assert!(dump.contains(".F : Boolean (Little) = True"));
    assert!(dump.contains("0000..0004"));
    assert!(inspect(&target, &bytes[..5]).unwrap().contains("<truncated:"));
    let mut trailing = bytes.clone();
    trailing.extend([9, 9, 9]);
    assert!(inspect(&target, &trailing).unwrap().contains("trailing 3 byte(s) ignored"));

    let when_model = define_model(ModelDef::new("InspectWhen", vec![
        FieldDef::new("Armed", 0, s(ScalarType::Bool)),
        FieldDef::new("Yield", 1, s(ScalarType::Int32)).with_when("Armed"),
        FieldDef::new("Level", 2, s(ScalarType::Int32)).with_optional(true),
    ])).unwrap();
    let when_target = LayoutTarget::Model(when_model.clone());
    let off_bytes = serialize(&when_model, &row(vec![
        ("Armed", Value::Bool(false)), ("Yield", Value::Int(42)), ("Level", Value::Int(7)),
    ])).unwrap();
    assert!(inspect(&when_target, &off_bytes).unwrap().contains(".Yield : <absent: When 'Armed' was not true>"));
    let on_bytes = serialize(&when_model, &row(vec![
        ("Armed", Value::Bool(true)), ("Yield", Value::Int(42)), ("Level", Value::Int(7)),
    ])).unwrap();
    assert!(inspect(&when_target, &on_bytes[..5]).unwrap().contains(".Level : <absent: end of input>"));
    assert!(inspect(&LayoutTarget::Model(golden_bits()), &serialize(&golden_bits(), &row(vec![
        ("Kind", Value::UInt(3)), ("Flags", Value::UInt(5)),
    ])).unwrap()).unwrap().contains("bits 2+3 of 8 (Little) = 5"));
}

#[test]
fn inspect_entries_mirror() {
    let model = golden_primitives();
    let target = LayoutTarget::Model(model.clone());
    let value = row(vec![
        ("A", Value::Int(42)), ("B", Value::UInt(5)), ("C", Value::UInt(300)),
        ("D", Value::Int(-1)), ("E", Value::Str("Hi".into())), ("F", Value::Bool(true)),
    ]);
    let bytes = serialize(&model, &value).unwrap();
    let entries = inspect_entries(&target, &bytes).unwrap();
    let dump = inspect(&target, &bytes).unwrap();
    assert_eq!(entries.len(), dump.lines().count());
    let a = entries.iter().find(|e| e.path.ends_with(".A")).expect("A entry");
    assert_eq!(a.offset, 0);
    assert_eq!(a.end_offset, 4);
    assert_eq!(a.preview.as_deref(), Some("42"));
    assert!(a.description.contains("Int32"));
    assert!(!a.is_marker);

    let truncated = inspect_entries(&target, &bytes[..5]).unwrap();
    let last = truncated.last().expect("last");
    assert!(last.is_marker);
    assert!(last.description.starts_with("truncated:"), "{}", last.description);
    assert_eq!(last.offset, -1);

    let when_model = define_model(ModelDef::new("EntriesWhen", vec![
        FieldDef::new("Armed", 0, s(ScalarType::Bool)),
        FieldDef::new("Level", 1, s(ScalarType::Int32)).with_optional(true),
    ])).unwrap();
    let wb = serialize(&when_model, &row(vec![
        ("Armed", Value::Bool(true)), ("Level", Value::Int(7)),
    ])).unwrap();
    let absent = inspect_entries(&LayoutTarget::Model(when_model), &wb[..1]).unwrap();
    let level = absent.iter().find(|e| e.path.ends_with(".Level")).expect("Level entry");
    assert!(level.is_marker);
    assert!(level.description.starts_with("absent:"), "{}", level.description);
    assert_eq!(level.end_offset, -1);
}

// ---------------------------------------------------------------------------
// Direct reader/writer, streams, bit helpers, chunks, pointer
// ---------------------------------------------------------------------------

#[test]
fn direct_reader_writer() {
    let mut w = WireWriter::new();
    w.write_i32(0x0102_0304, Endian::Big);
    w.write_u16(0x0506, Endian::Little);
    w.write_i8(-5);
    w.write_string_u8("hi").unwrap();
    w.write_string_u16("hé").unwrap();
    w.write_string_u32("x").unwrap();
    w.write_f16(1.5, Endian::Little);
    let bytes = w.into_bytes();

    let mut r = WireReader::new(&bytes);
    assert_eq!(r.read_i32(Endian::Big).unwrap(), 0x0102_0304);
    assert_eq!(r.read_u16(Endian::Little).unwrap(), 0x0506);
    assert_eq!(r.read_i8().unwrap(), -5);
    assert_eq!(r.read_string_u8().unwrap(), "hi");
    assert_eq!(r.read_string_u16().unwrap(), "hé");
    assert_eq!(r.read_string_u32().unwrap(), "x");
    assert_eq!(r.read_f16(Endian::Little).unwrap(), 1.5);
    assert!(r.at_end());
    assert_eq!(r.try_read_u8(), None);

    assert!(WireWriter::new().write_string_u8(&"x".repeat(256)).map_err(|e| e.message().to_string())
        .unwrap_err().contains("exceeds U8 max"));

    let mut r2 = WireReader::new(&[1, 2, 3, 4, 5]);
    r2.align(4);
    assert_eq!(r2.position(), 0);
    r2.move_by(1).unwrap();
    r2.align(4);
    assert_eq!(r2.position(), 4);
    assert_eq!(r2.try_read_bytes(2), None);
    assert_eq!(r2.position(), 4);
    r2.set_position(0).unwrap();
    assert_eq!(r2.try_read_bytes(2), Some(vec![1, 2]));
    assert!(matches!(r2.set_position(6), Err(ScribeError::PointerOverflow(_))));
    assert!(matches!(r2.move_by(-3), Err(ScribeError::PointerOverflow(_))));

    let mut r3 = WireReader::new(&[9, 8]);
    let mut dest = [0u8; 2];
    r3.read_exactly_into(&mut dest).unwrap();
    assert_eq!(dest, [9, 8]);
    expect_err_contains(r3.read_exactly_into(&mut dest), "Cannot read 2 bytes at position 2 (got 0)");

    let text = b"123456789";
    let mut r4 = WireReader::new(text);
    r4.skip(3).unwrap();
    assert_eq!(r4.crc32(), 0xcbf4_3926);
    assert_eq!(r4.crc32c(), 0xe306_9283);
    assert_eq!(r4.byte_at(0).unwrap(), 0x31);
    assert_eq!(r4.to_bytes(), text);
}

#[test]
fn write_object_read_object_size() {
    let model = golden_primitives();
    let value = row(vec![
        ("A", Value::Int(1)), ("B", Value::UInt(2)), ("C", Value::UInt(3)),
        ("D", Value::Int(4)), ("E", Value::Str("x".into())), ("F", Value::Bool(true)),
    ]);
    let mut w = WireWriter::new();
    write_object(&mut w, &model, &value, ScribeOptions::default()).unwrap();
    assert_eq!(w.as_bytes(), serialize(&model, &value).unwrap().as_slice());
    assert_eq!(serialized_size(&model, &value).unwrap(), serialize(&model, &value).unwrap().len());

    let bytes = serialize(&model, &value).unwrap();
    let mut r = WireReader::new(&bytes);
    let back = read_object(&mut r, &model, ScribeOptions::default()).unwrap();
    assert_eq!(int_of(&back, "A"), 1);
    assert_eq!(str_of(&back, "E"), "x");
}

#[test]
fn mutable_and_immutable_streams() {
    let mut stream = MutableStream::new();
    stream.write_bytes(&[0x44, 0x33, 0x22, 0x11]);
    stream.write_bytes(&[2, b'O', b'k']);
    assert_eq!(stream.len(), 7);
    assert_eq!(stream.position(), 7);

    // Writes overwrite at the cursor inside existing content.
    stream.set_position(0);
    assert_eq!(stream.read_bytes(4).unwrap(), vec![0x44, 0x33, 0x22, 0x11]);
    stream.set_position(0);
    stream.write_bytes(&[0x66, 0x55]);
    assert_eq!(&stream.to_bytes()[..2], &[0x66, 0x55]);
    assert_eq!(stream.len(), 7);

    stream.fill_with(0xee);
    assert_eq!(stream.to_bytes(), vec![0xee; 7]);
    assert_eq!(stream.position(), 7);

    let mut copy = stream.clone_stream();
    copy.set_position(0);
    copy.write_bytes(&[1]);
    assert_eq!(stream.to_bytes()[0], 0xee);

    // Model write/read through the stream layer.
    let model = golden_primitives();
    let value = primitives_row();
    let mut ms = MutableStream::new();
    ms.write_bytes(&[0xee]);
    ms.write_model(&model, &value, ScribeOptions::default()).unwrap();
    assert_eq!(ms.len(), 1 + serialized_size(&model, &value).unwrap());
    ms.set_position(1);
    let back = ms.read_model(&model, ScribeOptions::default()).unwrap();
    assert_eq!(int_of(&back, "A"), 0x0102_0304);

    let mut im = ImmutableStream::new(&serialize(&model, &value).unwrap());
    assert_eq!(im.len(), serialized_size(&model, &value).unwrap());
    let back = im.read_model(&model, ScribeOptions::default()).unwrap();
    assert_eq!(int_of(&back, "A"), 0x0102_0304);
}

#[test]
fn stream_builder_consume_once() {
    let mut builder = StreamBuilder::new().with_mutable(MutableStream::from_bytes(&[1, 2, 3]));
    let mutable = builder.build_mutable_stream().unwrap();
    assert_eq!(mutable.len(), 3);
    assert!(matches!(builder.build_mutable_stream(), Err(ScribeError::ContextNull(_))));

    let mut empty = create_stream_builder();
    assert!(matches!(empty.build_mutable_stream(), Err(ScribeError::ContextNull(_))));
    assert!(matches!(empty.build_immutable_stream(), Err(ScribeError::ContextNull(_))));
    assert_eq!(create_mutable_stream().len(), 0);
}

#[test]
fn bitpack_helpers() {
    let packed = pack_u32(&[(0b101, 3), (0b11, 2)]).unwrap();
    assert_eq!(packed, 0b11101);
    assert_eq!(unpack_u32(packed, &[3, 2]).unwrap(), vec![0b101, 0b11]);
    assert_eq!(get_bits(packed, 3, 2).unwrap(), 0b11);
    assert_eq!(set_bits(0, 4, 3, 0b101).unwrap(), 0b1010000);
    assert_eq!(mask_u32(3), 0b111);
    assert_eq!(mask_u32(32), 0xffff_ffff);
    assert_eq!(mask_u64(64), u64::MAX);

    assert_eq!(get_signed_bits(0b101, 0, 3).unwrap(), -3);
    assert_eq!(set_signed_bits(0, 0, 3, -3).unwrap(), 0b101);
    assert_eq!(get_signed_bits64(0b101, 0, 3).unwrap(), -3);

    let packed64 = pack_u64(&[(5, 3), (7, 3)]).unwrap();
    assert_eq!(packed64, 61);
    assert_eq!(unpack_u64(packed64, &[3, 3]).unwrap(), vec![5, 7]);
    assert_eq!(get_bits64(set_bits64(0, 10, 4, 9).unwrap(), 10, 4).unwrap(), 9);

    assert!(get_bits(0, 31, 2).is_err());
    // Rust masks oversized fields (the TS port throws instead — documented divergence).
    assert_eq!(set_bits(0, 0, 3, 8).unwrap(), 0);
    assert!(pack_u32(&[(1, 33)]).is_err());
}

#[test]
fn bitwise_helpers() {
    assert_eq!(clear_bit(0xffu32, 1), 0xfd);
    assert_eq!(set_bit(0u32, 5), 32);
    assert!(is_bit_set(32u32, 5));
    assert!(!is_bit_set(32u32, 4));
    assert_eq!(extract_value(0b110110u32, 2, 3), 0b101);
    assert_eq!(insert_value(0u32, 4, 0b11), 0b110000);
    assert!(has_flag(0b110u32, 0b100));
    assert!(!has_flag(0b110u32, 0b001));
    assert_eq!(set_flag(0b100u32, 0b001), 0b101);
    assert_eq!(clear_flag(0b111u32, 0b010), 0b101);
    assert_eq!(set_bit(0u64, 40), 1u64 << 40);
    assert_eq!(extract_value(0xffu64 << 8, 8, 8), 0xff);
}

#[test]
fn chunks_partition() {
    let data: Vec<u8> = (0..10).collect();
    let chunks = generate_chunks(4, &data).unwrap();
    assert_eq!(chunks.iter().map(|c| c.position).collect::<Vec<_>>(), vec![0, 4, 8]);
    assert_eq!(chunks.iter().map(|c| c.data.len()).collect::<Vec<_>>(), vec![4, 4, 2]);
    assert_eq!(chunks[1].data, &[4, 5, 6, 7]);
    assert!(generate_chunks(0, &data).is_err());

    let regrouped = streamscribe::chunks::generate_chunks_from(3, data.chunks(1)).unwrap();
    assert_eq!(regrouped.iter().map(|c| c.len()).collect::<Vec<_>>(), vec![3, 3, 3, 1]);
    let flat: Vec<u8> = regrouped.into_iter().flatten().collect();
    assert_eq!(flat, data);
}

#[test]
fn interactive_pointer_boundaries() {
    let mut pointer = InteractivePointer::new(0, 3);
    assert_eq!(pointer.current(), 0);
    pointer.advance().unwrap();
    pointer.set_offset(2).unwrap();
    assert_eq!(pointer.current(), 3);
    assert!(matches!(pointer.advance(), Err(ScribeError::PointerOverflow(_))));
    pointer.regress().unwrap();
    pointer.set_position(0).unwrap();
    assert_eq!(pointer.current(), 0);
    assert!(pointer.set_boundaries(2, 5).is_err());
    pointer.set_start_boundary(0).unwrap();
    pointer.set_stop_boundary(2).unwrap();
    assert_eq!(pointer.stop(), 2);
    assert!(matches!(pointer.set_offset(3), Err(ScribeError::PointerOverflow(_))));
}

// ---------------------------------------------------------------------------
// Frame / tagged scanning
// ---------------------------------------------------------------------------

#[test]
fn scan_frames_reports() {
    let opts = ScribeFramingOptions::default();
    let mut both = write_message_frame(&[1, 2, 3], &opts).unwrap();
    both.extend(write_message_frame(&[4], &opts).unwrap());
    let frames = scan_frames(&both, &opts);
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].index, 0);
    assert_eq!(frames[0].offset, 0);
    assert_eq!(frames[0].payload_offset, 4);
    assert_eq!(frames[0].payload_length, 3);
    assert_eq!(frames[0].total_length, 7);
    assert!(frames[0].complete);
    assert_eq!(frames[1].offset, 7);
    assert_eq!(frames[1].payload_length, 1);
    assert!(frames[1].complete);

    let cut_payload = scan_frames(&both[..6], &opts);
    assert_eq!(cut_payload.len(), 1);
    assert!(!cut_payload[0].complete);
    assert_eq!(cut_payload[0].payload_length, 3);

    let one = write_message_frame(&[9], &opts).unwrap();
    let cut_header = scan_frames(&one[..3], &opts);
    assert_eq!(cut_header.len(), 1);
    assert!(!cut_header[0].complete);
    assert_eq!(cut_header[0].payload_length, 0);
    assert!(scan_frames(&[], &opts).is_empty());

    let be_opts = ScribeFramingOptions::default()
        .with_prefix(ScribeFrameLengthPrefix::U16)
        .with_endian(Endian::Big);
    let be = scan_frames(&[0x00, 0x03, 9, 8, 7], &be_opts);
    assert_eq!(be.len(), 1);
    assert_eq!(be[0].payload_offset, 2);
    assert_eq!(be[0].payload_length, 3);
    assert!(be[0].complete);
}

#[test]
fn scan_tagged_fields_reports() {
    let bytes = write_tagged(&[(1, &[0xaau8][..]), (3, &[0xbbu8, 0xcc][..])]).unwrap();
    let fields = scan_tagged_fields(&bytes);
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0].tag, 1);
    assert_eq!(fields[0].offset, 0);
    assert_eq!(fields[0].payload_offset, 8);
    assert_eq!(fields[0].payload_length, 1);
    assert!(fields[0].complete);
    assert_eq!(fields[1].tag, 3);
    assert_eq!(fields[1].offset, 9);
    assert_eq!(fields[1].payload_length, 2);

    // Out of order: hand-build tag 3 then tag 2.
    let mut w = WireWriter::new();
    w.write_u32(3, Endian::Little);
    w.write_u32(1, Endian::Little);
    w.write_u8(7);
    w.write_u32(2, Endian::Little);
    w.write_u32(1, Endian::Little);
    w.write_u8(8);
    let oo = scan_tagged_fields(&w.into_bytes());
    assert_eq!(oo.len(), 2);
    assert_eq!(oo[1].tag, 2);
    assert!(!oo[1].complete);

    let cut = scan_tagged_fields(&bytes[..18]);
    assert_eq!(cut.len(), 2);
    assert!(!cut[1].complete);
    assert_eq!(cut[1].payload_length, 2);
    assert!(scan_tagged_fields(&[]).is_empty());
}

// ---------------------------------------------------------------------------
// JSON projection (fix153)
// ---------------------------------------------------------------------------

fn json_models() -> (ModelDef, UnionDef) {
    let inner = define_model(ModelDef::new("JsonInner", vec![
        FieldDef::new("Note", 0, TypeOptions::string()),
        FieldDef::new("Score", 1, s(ScalarType::Float64)),
    ])).unwrap();
    let ping = define_model(ModelDef::new("JsonPing", vec![
        FieldDef::new("Seq", 0, s(ScalarType::Int32)),
    ])).unwrap();
    let reading = define_model(ModelDef::new("JsonReading", vec![
        FieldDef::new("Value", 0, s(ScalarType::Int32)),
    ])).unwrap();
    let signal = UnionDef::new("JsonSignal", vec![(1, Arc::new(ping)), (2, Arc::new(reading))]);
    let mut kind = EnumDef::new("JsonColor", ScalarType::Byte);
    kind.values.insert("Red".into(), 1);
    kind.values.insert("Blue".into(), 2);
    let outer = define_model(ModelDef::new("JsonOuter", vec![
        FieldDef::new("Id", 0, s(ScalarType::Int32)),
        FieldDef::new("Enabled", 1, s(ScalarType::Bool)),
        FieldDef::new("Kind", 2, TypeOptions::enum_def(Arc::new(kind))),
        FieldDef::new("Blob", 3, TypeOptions::bytes()),
        FieldDef::new("Inner", 4, TypeOptions::model(Arc::new(inner))),
        FieldDef::new("Signal", 5, TypeOptions::union(Arc::new(signal.clone()))),
        FieldDef::new("Tag", 6, TypeOptions::string()).with_optional(true),
    ])).unwrap();
    (outer, signal)
}

#[test]
fn json_projection_round_trips() {
    let (outer, signal) = json_models();
    let target = LayoutTarget::Model(outer);
    let value = Value::Model(row(vec![
        ("Id", Value::Int(42)),
        ("Enabled", Value::Bool(true)),
        ("Kind", Value::Int(2)),
        ("Blob", Value::Bytes(vec![1, 2, 250])),
        ("Inner", Value::Model(row(vec![
            ("Note", Value::Str("héllo".into())),
            ("Score", Value::Float(1.5)),
        ]))),
        ("Signal", Value::Union {
            tag: 2,
            value: Box::new(row(vec![("Value", Value::Int(-7))])),
        }),
        ("Tag", Value::Str(String::new())),
    ]));
    let json = serialize_json(&target, &value).unwrap();
    assert!(json.contains("\"Id\":42"), "{json}");
    assert!(json.contains("\"Blob\":\"AQL6\""));
    assert!(json.contains("\"tag\":\"JsonReading\""));
    assert!(!json.contains("\"Tag\""), "Optional at default is omitted: {json}");

    let back = deserialize_json(&target, &json).unwrap();
    let back_row = match &back {
        Value::Model(r) => r.clone(),
        other => panic!("expected Model, got {other:?}"),
    };
    assert_eq!(int_of(&back_row, "Id"), 42);
    assert_eq!(int_of(&back_row, "Kind"), 2);
    assert_eq!(bytes_of(&back_row, "Blob"), vec![1, 2, 250]);
    match row_get(&back_row, "Inner") {
        Some(Value::Model(ref inner)) => assert_eq!(str_of(inner, "Note"), "héllo"),
        other => panic!("expected inner model, got {other:?}"),
    }
    match row_get(&back_row, "Signal") {
        Some(Value::Union { ref tag, ref value }) => {
            assert_eq!(*tag, 2);
            assert_eq!(int_of(value, "Value"), -7);
        }
        other => panic!("expected union, got {other:?}"),
    }
    assert_eq!(str_of(&back_row, "Tag"), "");

    let union_value = Value::Union {
        tag: 1,
        value: Box::new(row(vec![("Seq", Value::Int(9))])),
    };
    let union_json = serialize_json_union(&signal, &union_value).unwrap();
    assert!(union_json.contains("\"tag\":\"JsonPing\""));
    match deserialize_json_union(&signal, &union_json).unwrap() {
        Value::Union { tag, value } => {
            assert_eq!(tag, 1);
            assert_eq!(int_of(&value, "Seq"), 9);
        }
        other => panic!("expected union, got {other:?}"),
    }
}

#[test]
fn json_projection_rejects() {
    let (outer, _signal) = json_models();
    let target = LayoutTarget::Model(outer.clone());
    let non_finite = Value::Model(row(vec![
        ("Id", Value::Int(1)),
        ("Enabled", Value::Bool(true)),
        ("Kind", Value::Int(1)),
        ("Blob", Value::Bytes(vec![])),
        ("Inner", Value::Model(row(vec![
            ("Note", Value::Str("x".into())),
            ("Score", Value::Float(f64::INFINITY)),
        ]))),
        ("Signal", Value::Union {
            tag: 1,
            value: Box::new(row(vec![("Seq", Value::Int(1))])),
        }),
    ]));
    assert!(serialize_json(&target, &non_finite).is_err());

    let converted = define_model(ModelDef::new("JsonConverted", vec![
        FieldDef::new("Blob", 0, TypeOptions::bytes().with_converter(lz4_converter())),
    ])).unwrap();
    let converted_target = LayoutTarget::Model(converted);
    assert!(serialize_json(&converted_target, &Value::Model(row(vec![
        ("Blob", Value::Bytes(vec![1])),
    ]))).is_err());
    assert!(deserialize_json(&converted_target, "{\"Blob\":\"AQ==\"}").is_err());
}

// ---------------------------------------------------------------------------
// IDL (fix153)
// ---------------------------------------------------------------------------

#[test]
fn idl_parse_builds_and_serializes() {
    let doc = streamscribe::idl::parse_idl(
        "# comment\n\
         enum Color : byte { Red = 1, Blue = 2 }\n\
         model Inner { 0: string note; 1: float score }\n\
         model Ping { 0: int32 seq }\n\
         union Signal { 1: Ping }\n\
         model Outer {\n\
           0: int32 id\n\
           1: Color kind\n\
           2: bytes blob\n\
           3: Inner inner\n\
           4: Signal signal\n\
           5: list<int32> values\n\
           6: bool armed\n\
           7: uint32 flags (bitOffset=0, bitWidth=3)\n\
           7: uint32 mode (bitOffset=3, bitWidth=5)\n\
           8: int32 extra (when=\"armed == true\")\n\
           9: string tail (optional)\n\
         }\n",
    ).unwrap();
    assert_eq!(doc.enums[0].name, "Color");
    assert_eq!(doc.unions[0].name, "Signal");
    let outer = doc.models.iter().find(|m| m.name == "Outer").expect("Outer model");
    let defined = define_model(outer.as_ref().clone()).unwrap();

    let value = row(vec![
        ("id", Value::Int(3)),
        ("kind", Value::UInt(2)),
        ("blob", Value::Bytes(vec![9, 8])),
        ("inner", Value::Model(row(vec![
            ("note", Value::Str("n".into())),
            ("score", Value::Float(2.5)),
        ]))),
        ("signal", Value::Union {
            tag: 1,
            value: Box::new(row(vec![("seq", Value::Int(5))])),
        }),
        ("values", Value::List(vec![Value::Int(1), Value::Int(2), Value::Int(3)])),
        ("armed", Value::Bool(true)),
        ("flags", Value::UInt(5)),
        ("mode", Value::UInt(17)),
        ("extra", Value::Int(33)),
        ("tail", Value::Str(String::new())),
    ]);
    let back = deserialize(&defined, &serialize(&defined, &value).unwrap()).unwrap();
    assert_eq!(int_of(&back, "id"), 3);
    assert_eq!(int_of(&back, "kind"), 2);
    assert_eq!(bytes_of(&back, "blob"), vec![9, 8]);
    match row_get(&back, "inner") {
        Some(Value::Model(ref inner)) => {
            assert_eq!(str_of(inner, "note"), "n");
            assert_eq!(row_get(inner, "score"), Some(&Value::Float(2.5)));
        }
        other => panic!("expected inner model, got {other:?}"),
    }
    match row_get(&back, "signal") {
        Some(Value::Union { ref tag, ref value }) => {
            assert_eq!(*tag, 1);
            assert_eq!(int_of(value, "seq"), 5);
        }
        other => panic!("expected union, got {other:?}"),
    }
    assert_eq!(
        row_get(&back, "values"),
        Some(&Value::List(vec![Value::Int(1), Value::Int(2), Value::Int(3)]))
    );
    assert_eq!(row_get(&back, "armed"), Some(&Value::Bool(true)));
    assert_eq!(int_of(&back, "flags"), 5);
    assert_eq!(int_of(&back, "mode"), 17);
    assert_eq!(int_of(&back, "extra"), 33);
    assert_eq!(str_of(&back, "tail"), "");

    let target = LayoutTarget::Model(defined);
    assert!(to_csharp(&target).contains("[ScribeField(0)]"));
    assert!(to_json_schema(&target).contains("\"Outer\""));

    assert!(streamscribe::idl::parse_idl("model Bad { 0: nosuchtype x }").is_err());
    assert!(streamscribe::idl::parse_idl("model Bad { 0: int32 x (bogus=1) }").is_err());
    assert!(streamscribe::idl::parse_idl("model Bad { 0: int32 x; 0: int32 y }").is_err());
}
