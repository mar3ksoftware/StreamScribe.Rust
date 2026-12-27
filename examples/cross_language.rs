//! Cross-language integration adapter (Rust port).
//!
//! Driven by tools/cross-language/run.py in the StreamScribe (.NET) repo.
//!   cargo run --example cross_language -- encode <corpus.json> <out.json>
//!   cargo run --example cross_language -- verify <corpus.json> <exchangeDir> <out.json>
//!
//! encode: for every corpus case, encode the row and report the hex bytes,
//! plus decodeOk (decode corpus hex -> re-encode == corpus hex) and shortOk
//! (decode shortHex -> re-encode starts with shortHex; null when no short form).
//! verify: for every `<exchangeDir>/<sourcePort>/<case>.bin`, decode with
//! this port and re-encode; ok = re-encoded bytes == the file bytes. This
//! is the port-vs-port leg: bytes written by other ports must decode and
//! re-encode identically here.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde_json::{json, Value as Json};
use streamscribe::converters::crc32_converter;
use streamscribe::decimal::ScribeDecimal;
use streamscribe::guid::ScribeGuid;
use streamscribe::model::{define_model, deserialize, serialize};
use streamscribe::times::ScribeDateTimeOffset;
use streamscribe::typed::{read_typed, write_typed, TypedEnv};
use streamscribe::writer::WireWriter;
use streamscribe::{
    CodecContext, Endian, EnumDef, FieldDef, IntFormat, ScribeLengthPrefix, ModelDef, Result as ScribeResult,
    Row, ScalarType, ScribeTextEncoding, TypeOptions, UnionDef, Value,
};

type AResult<T> = Result<T, String>;

fn conv<T>(r: ScribeResult<T>) -> AResult<T> {
    r.map_err(|e| e.message().to_string())
}

// ---------------------------------------------------------------------------
// Corpus state
// ---------------------------------------------------------------------------

struct Corpus {
    raw: Json,
    models: HashMap<String, Arc<ModelDef>>,
    unions: HashMap<String, Arc<UnionDef>>,
}

impl Corpus {
    fn model_spec(&self, name: &str) -> &Json {
        &self.raw["models"][name]
    }

    fn build_union(&mut self, name: &str) -> AResult<Arc<UnionDef>> {
        if let Some(u) = self.unions.get(name) {
            return Ok(u.clone());
        }
        let spec = self.raw["unions"][name].clone();
        let mut cases: Vec<(u32, Arc<ModelDef>)> = Vec::new();
        if let Json::Object(map) = &spec["cases"] {
            for (tag, model_name) in map {
                let tag: u32 = tag.parse::<u32>().map_err(|e| format!("union tag: {e}"))?;
                let model_name = model_name.as_str().unwrap_or_default().to_string();
                cases.push((tag, self.build_model(&model_name)?));
            }
        }
        let union = Arc::new(UnionDef::new(spec["name"].as_str().unwrap_or(name), cases));
        self.unions.insert(name.to_string(), union.clone());
        Ok(union)
    }

    fn type_options(&mut self, spec: &Json) -> AResult<TypeOptions> {
        let ty_name = spec["type"].as_str().unwrap_or_default();
        let mut ty = match ty_name {
            "string" => TypeOptions::string(),
            "bytes" => TypeOptions::bytes(),
            "enum" => {
                let raw = &spec["enum_type"];
                let raw = if raw.is_null() { &spec["enumType"] } else { raw };
                let underlying = ScalarType::parse(raw["underlying"].as_str().unwrap_or("int32"))
                    .ok_or_else(|| format!("bad enum underlying in {spec}"))?;
                let mut values: BTreeMap<String, i128> = BTreeMap::new();
                if let Json::Object(map) = &raw["values"] {
                    for (k, v) in map {
                        values.insert(k.clone(), v.as_i64().unwrap_or(0) as i128);
                    }
                }
                let def = EnumDef {
                    name: raw["name"].as_str().unwrap_or_default().to_string(),
                    underlying,
                    values,
                };
                TypeOptions::enum_def(Arc::new(def))
            }
            "model" => {
                let model_name = spec["model"].as_str().unwrap_or_default().to_string();
                TypeOptions::model(self.build_model(&model_name)?)
            }
            "union" => {
                let union_name = spec["union"].as_str().unwrap_or_default().to_string();
                TypeOptions::union(self.build_union(&union_name)?)
            }
            "array" => {
                let elem = self.type_options(&spec["element"].clone())?;
                TypeOptions::array(elem)
            }
            "custom" => TypeOptions::scalar(ScalarType::Int32),
            _ => {
                let scalar = ScalarType::parse(ty_name)
                    .ok_or_else(|| format!("unknown corpus type {ty_name:?}"))?;
                TypeOptions::scalar(scalar)
            }
        };
        if let Some(e) = spec["endian"].as_str() {
            if let Some(endian) = Endian::parse(e) {
                ty = ty.with_endian(endian);
            }
        }
        if let Some(f) = spec["format"].as_str() {
            if let Some(format) = IntFormat::parse(f) {
                ty = ty.with_format(format);
            }
        }
        if let Some(p) = spec["lengthPrefix"].as_str() {
            if let Some(prefix) = ScribeLengthPrefix::parse(p) {
                ty = ty.with_prefix(prefix);
            }
        }
        if let Some(enc) = spec["textEncoding"].as_str() {
            if let Some(encoding) = ScribeTextEncoding::parse(enc) {
                ty = ty.with_encoding(encoding);
            }
        }
        if let Some(n) = spec["fixedLength"].as_u64() {
            ty = ty.with_fixed_length(n as usize);
        }
        if spec["converter"].as_str() == Some("crc32") {
            ty = ty.with_converter(crc32_converter());
        }
        Ok(ty)
    }

    fn build_model(&mut self, name: &str) -> AResult<Arc<ModelDef>> {
        if let Some(m) = self.models.get(name) {
            return Ok(m.clone());
        }
        let spec = self.model_spec(name).clone();
        let mut fields: Vec<FieldDef> = Vec::new();
        if let Json::Array(list) = &spec["fields"] {
            for f in list {
                let ty = self.type_options(f)?;
                let mut field = FieldDef::new(
                    f["name"].as_str().unwrap_or_default(),
                    f["order"].as_u64().unwrap_or(0) as u32,
                    ty,
                );
                if let (Some(off), Some(width)) = (f["bitOffset"].as_u64(), f["bitWidth"].as_u64()) {
                    field = field.with_bits(off as u32, width as u32);
                }
                if let Some(s) = f["countFrom"].as_str() {
                    field = field.with_count_from(s);
                }
                if let Some(s) = f["when"].as_str() {
                    field = field.with_when(s);
                }
                if f["optional"].as_bool() == Some(true) {
                    field = field.with_optional(true);
                }
                if let Some(n) = f["padAfter"].as_u64() {
                    field = field.with_pad_after(n as usize);
                }
                fields.push(field);
            }
        }
        let defined = conv(define_model(ModelDef::new(
            spec["name"].as_str().unwrap_or(name),
            fields,
        )))
        .map_err(|e| format!("define model {name}: {e}"))?;
        let arc = Arc::new(defined);
        self.models.insert(name.to_string(), arc.clone());
        Ok(arc)
    }

    fn build_all(&mut self) -> AResult<()> {
        let model_names: Vec<String> = self.raw["models"]
            .as_object()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        for name in &model_names {
            self.build_model(name)?;
        }
        let union_names: Vec<String> = self.raw["unions"]
            .as_object()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        for name in &union_names {
            self.build_union(name)?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Row conversion (type-directed; corpus tags per CONFORMANCE.md)
// ---------------------------------------------------------------------------

fn hex_decode(s: &str) -> AResult<Vec<u8>> {
    if s.len() % 2 != 0 {
        return Err(format!("odd hex length: {s}"));
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    for i in (0..bytes.len()).step_by(2) {
        let hi = (bytes[i] as char).to_digit(16).ok_or("bad hex")?;
        let lo = (bytes[i + 1] as char).to_digit(16).ok_or("bad hex")?;
        out.push(((hi << 4) | lo) as u8);
    }
    Ok(out)
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Days from 1970-01-01 to `y-m-d` (Howard Hinnant's algorithm).
fn days_from_civil(y0: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y0 - 1 } else { y0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// ISO-8601 UTC with millisecond precision -> Unix milliseconds (the
/// wire/canonical DateTime form in this port: `Value::DateTimeTicks`
/// values are written raw as int64 milliseconds).
fn iso_to_unix_millis(iso: &str) -> AResult<i64> {
    let num = |range: std::ops::Range<usize>| -> AResult<i64> {
        iso.get(range)
            .ok_or_else(|| format!("bad datetime {iso}"))?
            .parse::<i64>()
            .map_err(|_| format!("bad datetime {iso}"))
    };
    let year = num(0..4)?;
    let month = num(5..7)?;
    let day = num(8..10)?;
    let hour = num(11..13)?;
    let minute = num(14..16)?;
    let second = num(17..19)?;
    let millis: i64 = if iso.get(19..20) == Some(".") {
        let frac: String = iso[20..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        let mut padded = frac.clone();
        while padded.len() < 3 {
            padded.push('0');
        }
        padded[..3].parse::<i64>().map_err(|_| format!("bad datetime {iso}"))?
    } else {
        0
    };
    // days_from_civil returns days since 1970-01-01 (Hinnant's algorithm).
    let days = days_from_civil(year, month, day);
    Ok(days * 86_400_000
        + (hour * 3600 + minute * 60 + second) * 1_000
        + millis)
}

fn float_special(s: &str) -> AResult<f64> {
    Ok(match s {
        "NaN" => f64::NAN,
        "Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        "-0" => -0.0,
        _ => s.parse::<f64>().map_err(|_| format!("bad $float {s}"))?,
    })
}

fn tagged(v: &Json) -> Option<(&str, &Json)> {
    if let Json::Object(map) = v {
        if map.len() == 1 {
            let (k, val) = map.iter().next()?;
            if k.starts_with('$') {
                return Some((k.as_str(), val));
            }
        }
    }
    None
}

impl Corpus {
    fn convert_model(&self, name: &str, v: &Json) -> AResult<Row> {
        let obj = v.as_object().ok_or_else(|| format!("model {name} expects an object"))?;
        let spec = self.model_spec(name);
        let fields = spec["fields"]
            .as_array()
            .ok_or_else(|| format!("model {name} has no fields"))?;
        let mut row: Row = Vec::new();
        for (key, val) in obj {
            let fspec = fields
                .iter()
                .find(|f| f["name"].as_str() == Some(key.as_str()))
                .ok_or_else(|| format!("model {name} has no field {key}"))?;
            row.push((key.clone(), self.convert_value(fspec, val)?));
        }
        Ok(row)
    }

    fn convert_union(&self, spec: &Json, v: &Json) -> AResult<Value> {
        let obj = v.as_object().ok_or("union value expects an object")?;
        let tag = obj["tag"].as_u64().ok_or("union tag missing")? as u32;
        let union_name = spec["union"].as_str().unwrap_or_default();
        let uspec = &self.raw["unions"][union_name];
        let model_name = uspec["cases"][tag.to_string()]
            .as_str()
            .ok_or_else(|| format!("union {union_name} has no case {tag}"))?
            .to_string();
        let row = self.convert_model(&model_name, &obj["value"])?;
        Ok(Value::Union { tag, value: Box::new(row) })
    }

    fn convert_value(&self, spec: &Json, v: &Json) -> AResult<Value> {
        let ty = spec["type"].as_str().unwrap_or_default();
        if let Some((tag, val)) = tagged(v) {
            return match tag {
                "$i64" => {
                    let s = val.as_str().unwrap_or_default();
                    match ty {
                        "uint64" => s
                            .parse::<u64>()
                            .map(Value::UInt)
                            .map_err(|e| e.to_string()),
                        "timespan" => s
                            .parse::<i64>()
                            .map(Value::TimeSpanTicks)
                            .map_err(|e| e.to_string()),
                        _ => s.parse::<i64>().map(Value::Int).map_err(|e| e.to_string()),
                    }
                }
                "$bytes" => hex_decode(val.as_str().unwrap_or_default()).map(Value::Bytes),
                "$guid" => conv(ScribeGuid::parse(val.as_str().unwrap_or_default()))
                    .map(Value::Guid),
                "$decimal" => conv(ScribeDecimal::parse(val.as_str().unwrap_or_default()))
                    .map(Value::Decimal),
                "$datetime" => iso_to_unix_millis(val.as_str().unwrap_or_default())
                    .map(Value::DateTimeTicks),
                "$dto" => {
                    let ticks: i64 = val["ticks"]
                        .as_str()
                        .unwrap_or_default()
                        .parse::<i64>()
                        .map_err(|e| e.to_string())?;
                    let off = val["offsetMinutes"].as_i64().unwrap_or(0) as i16;
                    // Corpus ticks are clock ticks (local time), not UTC ticks.
                    Ok(Value::DateTimeOffset(ScribeDateTimeOffset::from_clock(
                        ticks, off,
                    )))
                }
                "$float" => float_special(val.as_str().unwrap_or_default()).map(Value::Float),
                "$union" => self.convert_union(spec, val),
                _ => Err(format!("unknown corpus tag {tag}")),
            };
        }
        match v {
            Json::Bool(b) => Ok(Value::Bool(*b)),
            Json::String(s) => {
                if ty == "char" {
                    let cp = s.chars().next().map(|c| c as i64).unwrap_or(0);
                    Ok(Value::Int(cp))
                } else {
                    Ok(Value::Str(s.clone()))
                }
            }
            Json::Number(n) => match ty {
                "float16" | "float32" | "float64" => Ok(Value::Float(
                    n.as_f64().ok_or("bad float")?,
                )),
                "uint64" | "uint32" | "uint16" | "byte" => Ok(Value::UInt(
                    n.as_u64().unwrap_or_else(|| n.as_i64().unwrap_or(0) as u64),
                )),
                _ => Ok(Value::Int(n.as_i64().ok_or("bad integer")?)),
            },
            Json::Array(items) => {
                let elem = &spec["element"];
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(self.convert_value(elem, item)?);
                }
                Ok(Value::List(out))
            }
            Json::Object(_) => match ty {
                "model" => {
                    let model_name = spec["model"].as_str().unwrap_or_default();
                    self.convert_model(model_name, v).map(Value::Model)
                }
                "union" => self.convert_union(spec, v),
                _ => Err(format!("unexpected object for type {ty}")),
            },
            Json::Null => Ok(Value::Null),
        }
    }
}

// ---------------------------------------------------------------------------
// Encode/decode a corpus case
// ---------------------------------------------------------------------------

impl Corpus {
    fn row_for_case(&self, case: &Json) -> AResult<Value> {
        if let Some(union_name) = case["union"].as_str() {
            let spec = json!({ "type": "union", "union": union_name });
            let inner = &case["row"]["$union"];
            return self.convert_union(&spec, inner);
        }
        let model_name = case["model"].as_str().unwrap_or_default();
        self.convert_model(model_name, &case["row"]).map(Value::Model)
    }

    fn encode_case(&self, case: &Json, value: &Value) -> AResult<Vec<u8>> {
        if let Some(union_name) = case["union"].as_str() {
            let union = self
                .unions
                .get(union_name)
                .ok_or_else(|| format!("union {union_name} not built"))?
                .clone();
            let ty = TypeOptions::union(union);
            let env = TypedEnv { endian: Endian::Little, prefix: ScribeLengthPrefix::VarUInt32 };
            let mut w = WireWriter::new();
            conv(write_typed(
                &mut w,
                &ty,
                value,
                env,
                &CodecContext::new(),
                None,
                None,
            ))?;
            return Ok(w.into_bytes());
        }
        let model_name = case["model"].as_str().unwrap_or_default();
        let model = self
            .models
            .get(model_name)
            .ok_or_else(|| format!("model {model_name} not built"))?;
        let row = match value {
            Value::Model(row) => row.clone(),
            _ => return Err("model case value is not a row".to_string()),
        };
        conv(serialize(model, &row))
    }

    fn decode_case(&self, case: &Json, bytes: &[u8]) -> AResult<Value> {
        if let Some(union_name) = case["union"].as_str() {
            let union = self
                .unions
                .get(union_name)
                .ok_or_else(|| format!("union {union_name} not built"))?
                .clone();
            let ty = TypeOptions::union(union);
            let env = TypedEnv { endian: Endian::Little, prefix: ScribeLengthPrefix::VarUInt32 };
            let mut r = streamscribe::reader::WireReader::new(bytes);
            return conv(read_typed(
                &mut r, &ty, env, &CodecContext::new(), None, None,
            ));
        }
        let model_name = case["model"].as_str().unwrap_or_default();
        let model = self
            .models
            .get(model_name)
            .ok_or_else(|| format!("model {model_name} not built"))?;
        conv(deserialize(model, bytes)).map(Value::Model)
    }
}

// ---------------------------------------------------------------------------
// Modes
// ---------------------------------------------------------------------------

fn run_encode(corpus: &mut Corpus, out_path: &str) -> AResult<()> {
    let cases = corpus.raw["cases"].as_array().cloned().unwrap_or_default();
    let mut results = Vec::new();
    for case in &cases {
        let name = case["name"].as_str().unwrap_or_default().to_string();
        let mut entry = json!({
            "name": name, "hex": null, "decodeOk": false, "shortOk": null, "error": null,
        });
        let encoded = corpus
            .row_for_case(case)
            .and_then(|row| corpus.encode_case(case, &row));
        match encoded {
            Err(e) => {
                entry["error"] = json!(format!("encode: {e}"));
                results.push(entry);
                continue;
            }
            Ok(bytes) => entry["hex"] = json!(bytes_to_hex(&bytes)),
        }
        let corpus_hex = case["hex"].as_str().unwrap_or_default();
        if let Ok(bytes) = hex_decode(corpus_hex) {
            if let Ok(decoded) = corpus.decode_case(case, &bytes) {
                if let Ok(re) = corpus.encode_case(case, &decoded) {
                    entry["decodeOk"] = json!(bytes_to_hex(&re) == corpus_hex);
                }
            }
        }
        if let Some(short_hex) = case["shortHex"].as_str() {
            let mut ok = false;
            if let Ok(bytes) = hex_decode(short_hex) {
                if let Ok(decoded) = corpus.decode_case(case, &bytes) {
                    if let Ok(re) = corpus.encode_case(case, &decoded) {
                        // Short forms cannot re-encode to the full bytes
                        // (trailing optionals decode to defaults), so the
                        // canonical check is a prefix check.
                        ok = bytes_to_hex(&re).starts_with(short_hex);
                    }
                }
            }
            entry["shortOk"] = json!(ok);
        }
        results.push(entry);
    }
    let out = json!({ "port": "rust", "cases": results });
    std::fs::write(out_path, format!("{}\n", serde_json::to_string_pretty(&out).unwrap()))
        .map_err(|e| e.to_string())
}

fn run_verify(corpus: &mut Corpus, exchange_dir: &str, out_path: &str) -> AResult<()> {
    let cases = corpus.raw["cases"].as_array().cloned().unwrap_or_default();
    let by_name: HashMap<String, Json> = cases
        .iter()
        .filter_map(|c| c["name"].as_str().map(|n| (n.to_string(), c.clone())))
        .collect();
    let mut results = Vec::new();
    let mut sources: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(exchange_dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            sources.push(entry.file_name().to_string_lossy().to_string());
        }
    }
    sources.sort();
    for source in &sources {
        let dir = format!("{exchange_dir}/{source}");
        let mut files: Vec<String> = Vec::new();
        for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name().to_string_lossy().to_string();
            if name.ends_with(".bin") {
                files.push(name);
            }
        }
        files.sort();
        for file in files {
            let case_name = file.trim_end_matches(".bin").to_string();
            let mut entry = json!({
                "case": case_name, "source": source, "ok": false, "rehex": null, "error": null,
            });
            let Some(case) = by_name.get(&case_name) else {
                entry["error"] = json!("unknown case for this corpus");
                results.push(entry);
                continue;
            };
            match std::fs::read(format!("{dir}/{file}")) {
                Err(e) => entry["error"] = json!(e.to_string()),
                Ok(bytes) => {
                    match corpus
                        .decode_case(case, &bytes)
                        .and_then(|decoded| corpus.encode_case(case, &decoded))
                    {
                        Err(e) => entry["error"] = json!(e),
                        Ok(re) => {
                            entry["rehex"] = json!(bytes_to_hex(&re));
                            entry["ok"] = json!(re == bytes);
                        }
                    }
                }
            }
            results.push(entry);
        }
    }
    results.sort_by(|a, b| {
        format!("{}/{}", a["source"], a["case"]).cmp(&format!("{}/{}", b["source"], b["case"]))
    });
    let out = json!({ "port": "rust", "results": results });
    std::fs::write(out_path, format!("{}\n", serde_json::to_string_pretty(&out).unwrap()))
        .map_err(|e| e.to_string())
}

fn run() -> AResult<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 || (args[1] != "encode" && args[1] != "verify") {
        eprintln!(
            "usage: cross_language encode <corpus.json> <out.json> | verify <corpus.json> <exchangeDir> <out.json>"
        );
        std::process::exit(2);
    }
    let text = std::fs::read_to_string(&args[2]).map_err(|e| e.to_string())?;
    let raw: Json = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let mut corpus = Corpus {
        raw,
        models: HashMap::new(),
        unions: HashMap::new(),
    };
    corpus.build_all()?;
    match args[1].as_str() {
        "encode" => run_encode(&mut corpus, &args[3]),
        _ => run_verify(&mut corpus, &args[3], &args[4]),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("adapter: {e}");
        std::process::exit(1);
    }
}
