//! Schema IDL parser (mirrors .NET `ScribeIdl.Parse`): a small text grammar —
//!
//! ```text
//! enum Name : underlying { A = 1, B = 2 }
//! model Name { order: type name (options); ... }
//! union Name { tag: CaseModel; ... }
//! ```
//!
//! Semicolons are optional and `#` starts a line comment. Field types are
//! the scalar names (`bool`, `byte`, …, `float`, `double`, `half`, `char`,
//! `string`, `bytes`, `guid`, `datetime`, `timespan`, `datetimeoffset`,
//! `decimal`; int32-style aliases accepted), a declared enum/model/union
//! name, `T[]` for arrays or `list<T>` for lists (`bytes` may not be a
//! collection element). Options mirror `FieldDef`: `format`, `endian`,
//! `prefix`, `encoding`, `fixedLength`, `countFrom`, `when` (quoted),
//! `optional`, `padAfter`, `bitOffset`, `bitWidth`. All failures are format
//! errors carrying the line number; the resulting definitions feed
//! serialize/deserialize and every schema exporter.
//!
//! Note on cycles: model/union cross-references are resolved by iterating
//! generations until the `Arc` graph is stable (bounded iteration), which
//! covers forward references and ordinary recursive models.

use crate::errors::*;
use crate::types::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// A parsed IDL document: model, enum and union definitions in source order
/// per kind.
#[derive(Debug, Clone, Default)]
pub struct ScribeIdlDocument {
    /// Model definitions.
    pub models: Vec<Arc<ModelDef>>,
    /// Enum definitions (each carries its declared name).
    pub enums: Vec<Arc<EnumDef>>,
    /// Union definitions whose cases reference the parsed models by tag.
    pub unions: Vec<Arc<UnionDef>>,
}

fn idl_fail(line: usize, message: &str) -> ScribeError {
    ScribeError::format(format!("IDL line {line}: {message}"))
}

#[derive(Debug, Clone, PartialEq)]
enum TokKind {
    Ident,
    Number,
    Str,
    Punct,
    Eof,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokKind,
    text: String,
    line: usize,
}

fn tokenize_idl(text: &str) -> Result<Vec<Token>> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens: Vec<Token> = Vec::new();
    let mut i = 0usize;
    let mut line = 1usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\n' {
            line += 1;
            i += 1;
            continue;
        }
        if ch == ' ' || ch == '\t' || ch == '\r' {
            i += 1;
            continue;
        }
        if ch == '#' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if ch == '"' {
            let start_line = line;
            i += 1;
            let mut value = String::new();
            let mut closed = false;
            while i < chars.len() {
                let c = chars[i];
                if c == '"' {
                    closed = true;
                    i += 1;
                    break;
                }
                if c == '\n' {
                    line += 1;
                }
                if c == '\\' && i + 1 < chars.len() {
                    let next = chars[i + 1];
                    value.push(match next {
                        'n' => '\n',
                        't' => '\t',
                        other => other,
                    });
                    i += 2;
                    continue;
                }
                value.push(c);
                i += 1;
            }
            if !closed {
                return Err(idl_fail(start_line, "unterminated string literal."));
            }
            tokens.push(Token { kind: TokKind::Str, text: value, line: start_line });
            continue;
        }
        if ch.is_ascii_alphabetic() || ch == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            tokens.push(Token {
                kind: TokKind::Ident,
                text: chars[start..i].iter().collect(),
                line,
            });
            continue;
        }
        if ch.is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            tokens.push(Token {
                kind: TokKind::Number,
                text: chars[start..i].iter().collect(),
                line,
            });
            continue;
        }
        tokens.push(Token { kind: TokKind::Punct, text: ch.to_string(), line });
        i += 1;
    }
    tokens.push(Token { kind: TokKind::Eof, text: String::new(), line });
    Ok(tokens)
}

#[derive(Debug, Clone)]
struct RawField {
    order: u32,
    type_text: String,
    is_list: bool,
    is_array: bool,
    name: String,
    options: Vec<(String, String)>,
    line: usize,
}

#[derive(Debug, Clone)]
struct RawModel {
    name: String,
    fields: Vec<RawField>,
    line: usize,
}

#[derive(Debug, Clone)]
struct RawEnum {
    name: String,
    underlying: String,
    members: Vec<(String, i128, usize)>,
    line: usize,
}

#[derive(Debug, Clone)]
struct RawUnion {
    name: String,
    cases: Vec<(u32, String, usize)>,
    line: usize,
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.pos]
    }
    fn next(&mut self) -> Token {
        let t = self.tokens[self.pos].clone();
        self.pos += 1;
        t
    }
    fn fail(&self, token: &Token, message: &str) -> ScribeError {
        idl_fail(token.line, message)
    }
    fn found_desc(token: &Token) -> String {
        if token.kind == TokKind::Eof {
            "end of input".to_string()
        } else {
            format!("'{}'", token.text)
        }
    }
    fn expect_punct(&mut self, p: &str) -> Result<Token> {
        let token = self.next();
        if token.kind != TokKind::Punct || token.text != p {
            return Err(self.fail(&token, &format!("expected '{p}' but found {}.", Self::found_desc(&token))));
        }
        Ok(token)
    }
    fn expect_ident(&mut self, what: &str) -> Result<Token> {
        let token = self.next();
        if token.kind != TokKind::Ident {
            return Err(self.fail(&token, &format!("expected {what} but found {}.", Self::found_desc(&token))));
        }
        Ok(token)
    }
    fn expect_number(&mut self, what: &str) -> Result<Token> {
        let token = self.next();
        if token.kind != TokKind::Number {
            return Err(self.fail(&token, &format!("expected {what} but found {}.", Self::found_desc(&token))));
        }
        Ok(token)
    }
    fn skip_sep(&mut self) {
        while self.peek().kind == TokKind::Punct && (self.peek().text == ";" || self.peek().text == ",") {
            self.pos += 1;
        }
    }
    fn at_punct(&self, p: &str) -> bool {
        self.peek().kind == TokKind::Punct && self.peek().text == p
    }
}

fn idl_scalar_type(name: &str) -> Option<ScalarType> {
    Some(match name {
        "bool" => ScalarType::Bool,
        "byte" => ScalarType::Byte,
        "sbyte" => ScalarType::SByte,
        "short" | "int16" => ScalarType::Int16,
        "ushort" | "uint16" => ScalarType::UInt16,
        "int" | "int32" => ScalarType::Int32,
        "uint" | "uint32" => ScalarType::UInt32,
        "long" | "int64" => ScalarType::Int64,
        "ulong" | "uint64" => ScalarType::UInt64,
        "float" => ScalarType::Float32,
        "double" => ScalarType::Float64,
        "half" => ScalarType::Float16,
        "char" => ScalarType::Char,
        "guid" => ScalarType::Guid,
        "datetime" => ScalarType::DateTime,
        "timespan" => ScalarType::TimeSpan,
        "datetimeoffset" => ScalarType::DateTimeOffset,
        "decimal" => ScalarType::Decimal,
        _ => return None,
    })
}

fn is_idl_integral(name: &str) -> bool {
    matches!(
        name,
        "byte" | "sbyte" | "short" | "int16" | "ushort" | "uint16" | "int" | "int32" | "uint" | "uint32"
            | "long" | "int64" | "ulong" | "uint64"
    )
}

/// Parses IDL text into model/enum/union definitions.
pub fn parse_idl(text: &str) -> Result<ScribeIdlDocument> {
    let tokens = tokenize_idl(text)?;
    let mut p = Parser { tokens, pos: 0 };
    let mut raw_models: Vec<RawModel> = Vec::new();
    let mut raw_enums: Vec<RawEnum> = Vec::new();
    let mut raw_unions: Vec<RawUnion> = Vec::new();

    while p.peek().kind != TokKind::Eof {
        let keyword = p.expect_ident("a declaration ('enum', 'model' or 'union')")?;
        match keyword.text.as_str() {
            "enum" => {
                let name_tok = p.expect_ident("an enum name")?;
                p.expect_punct(":")?;
                let underlying_tok = p.expect_ident("an enum underlying type")?;
                p.expect_punct("{")?;
                let mut members: Vec<(String, i128, usize)> = Vec::new();
                while !p.at_punct("}") {
                    if p.peek().kind == TokKind::Eof {
                        return Err(p.fail(p.peek(), &format!("enum '{}' is missing its closing '}}'.", name_tok.text)));
                    }
                    let member_tok = p.expect_ident("an enum member name")?;
                    p.expect_punct("=")?;
                    let negative = p.at_punct("-");
                    if negative {
                        p.pos += 1;
                    }
                    let value_tok = p.expect_number("an enum member value")?;
                    let v: i128 = value_tok.text.parse().unwrap_or(0);
                    members.push((member_tok.text.clone(), if negative { -v } else { v }, member_tok.line));
                    p.skip_sep();
                }
                p.expect_punct("}")?;
                raw_enums.push(RawEnum {
                    name: name_tok.text,
                    underlying: underlying_tok.text,
                    members,
                    line: keyword.line,
                });
            }
            "model" => {
                let name_tok = p.expect_ident("a model name")?;
                p.expect_punct("{")?;
                let mut fields: Vec<RawField> = Vec::new();
                while !p.at_punct("}") {
                    if p.peek().kind == TokKind::Eof {
                        return Err(p.fail(p.peek(), &format!("model '{}' is missing its closing '}}'.", name_tok.text)));
                    }
                    let order_tok = p.expect_number("a field order")?;
                    p.expect_punct(":")?;
                    let type_tok = p.expect_ident("a field type")?;
                    let mut type_text = type_tok.text.clone();
                    let mut is_list = false;
                    let mut is_array = false;
                    if type_text == "list" && p.at_punct("<") {
                        p.pos += 1;
                        let inner = p.expect_ident("a list element type")?;
                        type_text = inner.text.clone();
                        p.expect_punct(">")?;
                        is_list = true;
                    }
                    if p.at_punct("[") {
                        p.pos += 1;
                        p.expect_punct("]")?;
                        is_array = true;
                    }
                    let field_name_tok = p.expect_ident("a field name")?;
                    let mut options: Vec<(String, String)> = Vec::new();
                    if p.at_punct("(") {
                        p.pos += 1;
                        loop {
                            let opt_tok = p.expect_ident("an option name")?;
                            if p.at_punct("=") {
                                p.pos += 1;
                                let value_tok = p.next();
                                if !matches!(value_tok.kind, TokKind::Ident | TokKind::Str | TokKind::Number) {
                                    return Err(p.fail(&value_tok, &format!("expected a value for option '{}'.", opt_tok.text)));
                                }
                                options.push((opt_tok.text.clone(), value_tok.text.clone()));
                            } else {
                                options.push((opt_tok.text.clone(), "true".to_string()));
                            }
                            if p.at_punct(",") {
                                p.pos += 1;
                                continue;
                            }
                            break;
                        }
                        p.expect_punct(")")?;
                    }
                    fields.push(RawField {
                        order: order_tok.text.parse().unwrap_or(0),
                        type_text,
                        is_list,
                        is_array,
                        name: field_name_tok.text,
                        options,
                        line: order_tok.line,
                    });
                    p.skip_sep();
                }
                p.expect_punct("}")?;
                raw_models.push(RawModel { name: name_tok.text, fields, line: keyword.line });
            }
            "union" => {
                let name_tok = p.expect_ident("a union name")?;
                p.expect_punct("{")?;
                let mut cases: Vec<(u32, String, usize)> = Vec::new();
                while !p.at_punct("}") {
                    if p.peek().kind == TokKind::Eof {
                        return Err(p.fail(p.peek(), &format!("union '{}' is missing its closing '}}'.", name_tok.text)));
                    }
                    let tag_tok = p.expect_number("a union tag")?;
                    p.expect_punct(":")?;
                    let case_tok = p.expect_ident("a union case model name")?;
                    cases.push((tag_tok.text.parse().unwrap_or(0), case_tok.text.clone(), tag_tok.line));
                    p.skip_sep();
                }
                p.expect_punct("}")?;
                raw_unions.push(RawUnion { name: name_tok.text, cases, line: keyword.line });
            }
            other => {
                return Err(p.fail(&keyword, &format!("expected 'enum', 'model' or 'union' but found '{other}'.")));
            }
        }
    }

    // ---- validation ---------------------------------------------------------
    let mut declared: HashSet<String> = HashSet::new();
    let declare = |name: &str, line: usize, declared: &mut HashSet<String>| -> Result<()> {
        if !declared.insert(name.to_string()) {
            return Err(idl_fail(line, &format!("duplicate declaration '{name}'.")));
        }
        Ok(())
    };
    for e in &raw_enums {
        declare(&e.name, e.line, &mut declared)?;
    }
    for m in &raw_models {
        declare(&m.name, m.line, &mut declared)?;
    }
    for u in &raw_unions {
        declare(&u.name, u.line, &mut declared)?;
    }

    // ---- enums --------------------------------------------------------------
    let mut enums: Vec<Arc<EnumDef>> = Vec::new();
    let mut enum_by_name: HashMap<String, Arc<EnumDef>> = HashMap::new();
    for raw in &raw_enums {
        if !is_idl_integral(&raw.underlying) {
            return Err(idl_fail(
                raw.line,
                &format!("enum '{}' underlying type '{}' is not an integral type.", raw.name, raw.underlying),
            ));
        }
        let mut values: BTreeMap<String, i128> = BTreeMap::new();
        let mut seen_values: HashMap<i128, String> = HashMap::new();
        for (member_name, value, member_line) in &raw.members {
            if values.contains_key(member_name) {
                return Err(idl_fail(*member_line, &format!("duplicate member '{member_name}' in enum '{}'.", raw.name)));
            }
            if let Some(other) = seen_values.get(value) {
                return Err(idl_fail(
                    *member_line,
                    &format!("duplicate value {value} in enum '{}' ('{other}' and '{member_name}').", raw.name),
                ));
            }
            values.insert(member_name.clone(), *value);
            seen_values.insert(*value, member_name.clone());
        }
        let def = Arc::new(EnumDef {
            name: raw.name.clone(),
            underlying: idl_scalar_type(&raw.underlying).unwrap(),
            values,
        });
        enums.push(def.clone());
        enum_by_name.insert(raw.name.clone(), def);
    }

    // ---- union shape validation (cases + single-owner rule) -----------------
    let model_names: HashSet<&str> = raw_models.iter().map(|m| m.name.as_str()).collect();
    let mut case_owner: HashMap<String, String> = HashMap::new();
    for raw in &raw_unions {
        let mut tags: HashSet<u32> = HashSet::new();
        for (tag, type_name, line) in &raw.cases {
            if !model_names.contains(type_name.as_str()) {
                return Err(idl_fail(
                    *line,
                    &format!("union '{}' case '{type_name}' is not a declared model.", raw.name),
                ));
            }
            if !tags.insert(*tag) {
                return Err(idl_fail(*line, &format!("duplicate tag {tag} in union '{}'.", raw.name)));
            }
            if let Some(owner) = case_owner.get(type_name) {
                if owner != &raw.name {
                    return Err(idl_fail(
                        *line,
                        &format!("model '{type_name}' is a case of both '{owner}' and '{}'.", raw.name),
                    ));
                }
            }
            case_owner.insert(type_name.clone(), raw.name.clone());
        }
    }

    // ---- per-model field validation (names, orders) -------------------------
    for raw in &raw_models {
        let mut names: HashSet<&str> = HashSet::new();
        let mut groups: HashMap<u32, Vec<&RawField>> = HashMap::new();
        for field in &raw.fields {
            if !names.insert(field.name.as_str()) {
                return Err(idl_fail(field.line, &format!("duplicate field name '{}' in model '{}'.", field.name, raw.name)));
            }
            groups.entry(field.order).or_default().push(field);
        }
        for (order, group) in &groups {
            if group.len() > 1
                && !group.iter().all(|f| f.options.iter().any(|(k, _)| k == "bitWidth"))
            {
                return Err(idl_fail(
                    group[1].line,
                    &format!("duplicate order {order} in model '{}' (only bit fields may share an order).", raw.name),
                ));
            }
        }
    }

    // ---- build with iterative generations ------------------------------------
    let known_names: HashSet<String> = declared.clone();
    let mut model_gen: HashMap<String, Arc<ModelDef>> = raw_models
        .iter()
        .map(|m| (m.name.clone(), Arc::new(ModelDef::new(m.name.clone(), Vec::new()))))
        .collect();
    let mut union_gen: HashMap<String, Arc<UnionDef>> = raw_unions
        .iter()
        .map(|u| (u.name.clone(), Arc::new(UnionDef::new(u.name.clone(), Vec::new()))))
        .collect();

    let resolve_element = |type_text: &str,
                           line: usize,
                           as_element: bool,
                           models: &HashMap<String, Arc<ModelDef>>,
                           unions: &HashMap<String, Arc<UnionDef>>|
     -> Result<TypeOptions> {
        if type_text == "bytes" {
            if as_element {
                return Err(idl_fail(line, "'bytes' cannot be a collection element type."));
            }
            return Ok(TypeOptions::bytes());
        }
        if type_text == "string" {
            return Ok(TypeOptions::string());
        }
        if let Some(scalar) = idl_scalar_type(type_text) {
            return Ok(TypeOptions::scalar(scalar));
        }
        if let Some(def) = enum_by_name.get(type_text) {
            return Ok(TypeOptions::enum_def(def.clone()));
        }
        if let Some(def) = models.get(type_text) {
            return Ok(TypeOptions::model(def.clone()));
        }
        if let Some(def) = unions.get(type_text) {
            return Ok(TypeOptions::union(def.clone()));
        }
        if known_names.contains(type_text) {
            // Declared later in a kind not yet generated; resolution happens
            // on a later generation — treat as unresolved for this pass.
            return Err(idl_fail(line, &format!("unknown type '{type_text}'.")));
        }
        Err(idl_fail(line, &format!("unknown type '{type_text}'.")))
    };

    let int_option = |value: &str, opt_name: &str, line: usize| -> Result<i64> {
        let body = value.strip_prefix('-').unwrap_or(value);
        if body.is_empty() || !body.bytes().all(|b| b.is_ascii_digit()) {
            return Err(idl_fail(line, &format!("option '{opt_name}' expects an integer but found '{value}'.")));
        }
        value.parse::<i64>().map_err(|_| idl_fail(line, &format!("option '{opt_name}' expects an integer but found '{value}'.")))
    };

    let build_fields = |raw: &RawModel,
                        models: &HashMap<String, Arc<ModelDef>>,
                        unions: &HashMap<String, Arc<UnionDef>>|
     -> Result<Vec<FieldDef>> {
        let mut out: Vec<FieldDef> = Vec::new();
        for field in &raw.fields {
            let element = resolve_element(&field.type_text, field.line, field.is_list || field.is_array, models, unions)?;
            let mut ty: TypeOptions;
            if field.is_array || field.is_list {
                ty = TypeOptions::array(element);
                if field.is_list {
                    ty.collection = CollectionKind::List;
                }
            } else {
                ty = element;
            }
            let mut def = FieldDef::new(field.name.clone(), field.order, ty.clone());
            // endian first (encoding=utf16 depends on it)
            let endian_opt = field.options.iter().rev().find(|(k, _)| k == "endian").map(|(_, v)| v.clone());
            if let Some(v) = &endian_opt {
                if v != "little" && v != "big" {
                    return Err(idl_fail(field.line, &format!("option 'endian' on member '{}' must be 'little' or 'big'.", field.name)));
                }
                def.ty.endian = Some(if v == "big" { Endian::Big } else { Endian::Little });
            }
            for (opt_name, opt_value) in &field.options {
                match opt_name.as_str() {
                    "format" => {
                        let f = match opt_value.to_lowercase().as_str() {
                            "default" => IntFormat::Default,
                            "uint24" => IntFormat::UInt24,
                            "int24" => IntFormat::Int24,
                            "uint48" => IntFormat::UInt48,
                            "int48" => IntFormat::Int48,
                            "varuint32" => IntFormat::VarUInt32,
                            "varint32" => IntFormat::VarInt32,
                            "sevenbit" | "sevenbitencodedint" => IntFormat::SevenBit,
                            _ => {
                                return Err(idl_fail(field.line, &format!("unknown format '{opt_value}' on member '{}'.", field.name)))
                            }
                        };
                        if f != IntFormat::Default {
                            def.ty.format = f;
                        }
                    }
                    "endian" => {
                        // handled above; validated there
                    }
                    "prefix" => {
                        let pfx = match opt_value.to_lowercase().as_str() {
                            "varuint32" => ScribeLengthPrefix::VarUInt32,
                            "u8" => ScribeLengthPrefix::U8,
                            "u16" => ScribeLengthPrefix::U16,
                            "u32" => ScribeLengthPrefix::U32,
                            "none" => ScribeLengthPrefix::None,
                            _ => {
                                return Err(idl_fail(field.line, &format!("unknown prefix '{opt_value}' on member '{}'.", field.name)))
                            }
                        };
                        def.ty.length_prefix = Some(pfx);
                    }
                    "encoding" => {
                        let key = opt_value.to_lowercase().replace('-', "");
                        let enc = match key.as_str() {
                            "utf8" => ScribeTextEncoding::Utf8,
                            "ascii" => ScribeTextEncoding::Ascii,
                            "latin1" => ScribeTextEncoding::Latin1,
                            "utf16" => {
                                if def.ty.endian == Some(Endian::Big) {
                                    ScribeTextEncoding::Utf16Be
                                } else {
                                    ScribeTextEncoding::Utf16Le
                                }
                            }
                            _ => {
                                return Err(idl_fail(field.line, &format!("unknown encoding '{opt_value}' on member '{}'.", field.name)))
                            }
                        };
                        def.ty.text_encoding = Some(enc);
                    }
                    "fixedLength" => {
                        let v = int_option(opt_value, opt_name, field.line)?;
                        if v < 0 {
                            return Err(idl_fail(field.line, &format!("option 'fixedLength' on member '{}' must not be negative.", field.name)));
                        }
                        def.ty.fixed_length = Some(v as usize);
                    }
                    "padAfter" => {
                        let v = int_option(opt_value, opt_name, field.line)?;
                        if v < 0 {
                            return Err(idl_fail(field.line, &format!("option 'padAfter' on member '{}' must not be negative.", field.name)));
                        }
                        def.pad_after = v as usize;
                    }
                    "bitOffset" => {
                        let v = int_option(opt_value, opt_name, field.line)?;
                        def.bit_offset = Some(v as u32);
                    }
                    "bitWidth" => {
                        let v = int_option(opt_value, opt_name, field.line)?;
                        def.bit_width = Some(v as u32);
                    }
                    "countFrom" => def.count_from = Some(opt_value.clone()),
                    "when" => def.when = Some(opt_value.clone()),
                    "optional" => match opt_value.as_str() {
                        "true" => def.optional = true,
                        "false" => def.optional = false,
                        _ => {
                            return Err(idl_fail(field.line, &format!("option 'optional' on member '{}' must be true or false.", field.name)))
                        }
                    },
                    other => {
                        return Err(idl_fail(field.line, &format!("unknown option '{other}' on member '{}'.", field.name)));
                    }
                }
            }
            out.push(def);
        }
        Ok(out)
    };

    // Iterate generations until the Arc graph is stable (cap 130 passes —
    // far beyond the codec depth cap of 64 for cyclic schemas).
    for _pass in 0..130 {
        let mut new_models: HashMap<String, Arc<ModelDef>> = HashMap::new();
        for raw in &raw_models {
            let fields = build_fields(raw, &model_gen, &union_gen)?;
            new_models.insert(raw.name.clone(), Arc::new(ModelDef::new(raw.name.clone(), fields)));
        }
        let mut new_unions: HashMap<String, Arc<UnionDef>> = HashMap::new();
        for raw in &raw_unions {
            let mut cases: Vec<(u32, Arc<ModelDef>)> = Vec::new();
            for (tag, type_name, _line) in &raw.cases {
                cases.push((*tag, new_models[type_name].clone()));
            }
            new_unions.insert(raw.name.clone(), Arc::new(UnionDef::new(raw.name.clone(), cases)));
        }
        // Stability: every model field reference must point at the current
        // generation's Arc for that name.
        let stable = new_models.values().all(|m| {
            m.fields.iter().all(|f| match &f.ty.kind {
                TypeKind::Model(inner) => new_models
                    .get(&inner.name)
                    .map(|cur| Arc::ptr_eq(cur, inner))
                    .unwrap_or(false),
                TypeKind::Array(el) => match &el.kind {
                    TypeKind::Model(inner) => new_models
                        .get(&inner.name)
                        .map(|cur| Arc::ptr_eq(cur, inner))
                        .unwrap_or(false),
                    TypeKind::Union(inner) => new_unions
                        .get(&inner.name)
                        .map(|cur| Arc::ptr_eq(cur, inner))
                        .unwrap_or(false),
                    _ => true,
                },
                TypeKind::Union(inner) => new_unions
                    .get(&inner.name)
                    .map(|cur| Arc::ptr_eq(cur, inner))
                    .unwrap_or(false),
                _ => true,
            })
        });
        model_gen = new_models;
        union_gen = new_unions;
        if stable {
            break;
        }
    }

    let models: Vec<Arc<ModelDef>> = raw_models.iter().map(|m| model_gen[&m.name].clone()).collect();
    let unions: Vec<Arc<UnionDef>> = raw_unions.iter().map(|u| union_gen[&u.name].clone()).collect();
    Ok(ScribeIdlDocument { models, enums, unions })
}
