//! Schema exporters mirroring .NET `ScribeSchema` and the other ports:
//! JSON Schema of the JSON projection, plain DTO types in
//! TypeScript/Python/Go/Rust/Dart/Kotlin, annotated C# models, proto3, and
//! annotated model definitions (TS defineModel, Python @scribe_model, Go
//! scribe tags). These describe the *JSON projection / field layout*, not
//! byte layout (except the annotated forms, which carry wire options).
//!
//! All functions take a [`LayoutTarget`] (model or union root) and emit
//! nested types first collected transitively, in the same order as the
//! other ports.

use crate::layout::LayoutTarget;
use crate::model::sort_fields;
use crate::types::*;

/// Short type name: the part after the last `.`.
pub fn short_name(full_name: &str) -> &str {
    match full_name.rfind('.') {
        Some(i) => &full_name[i + 1..],
        None => full_name,
    }
}

fn json_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn sorted_cases(union: &UnionDef) -> Vec<(u32, std::sync::Arc<ModelDef>)> {
    let mut cases = union.cases.clone();
    cases.sort_by_key(|(tag, _)| *tag);
    cases
}

fn nested_model_of(t: &TypeOptions) -> Option<ModelDef> {
    match &t.kind {
        TypeKind::Model(m) => Some((**m).clone()),
        TypeKind::Array(element) => nested_model_of(element),
        _ => None,
    }
}

fn enum_values(def: &EnumDef) -> Vec<i128> {
    let mut values: Vec<i128> = def.values.values().copied().collect();
    values.sort();
    values
}

fn primitive_schema(scalar: ScalarType) -> &'static str {
    match scalar {
        ScalarType::Bool => "{\"type\":\"boolean\"}",
        ScalarType::Char => "{\"type\":\"string\"}",
        ScalarType::Guid => "{\"type\":\"string\",\"format\":\"uuid\"}",
        ScalarType::DateTime | ScalarType::DateTimeOffset => "{\"type\":\"string\",\"format\":\"date-time\"}",
        ScalarType::TimeSpan => "{\"type\":\"string\",\"format\":\"duration\"}",
        ScalarType::Float16 | ScalarType::Float32 | ScalarType::Float64 | ScalarType::Decimal => {
            "{\"type\":\"number\"}"
        }
        ScalarType::Byte | ScalarType::UInt16 | ScalarType::UInt32 | ScalarType::UInt64 => {
            "{\"type\":\"integer\",\"minimum\":0}"
        }
        _ => "{\"type\":\"integer\"}",
    }
}

fn enum_schema(def: &EnumDef) -> String {
    let values = enum_values(def);
    if values.is_empty() {
        return "{\"type\":\"integer\"}".to_string();
    }
    format!(
        "{{\"type\":\"integer\",\"enum\":[{}]}}",
        values.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(",")
    )
}

fn append_type_schema(t: &TypeOptions) -> String {
    match &t.kind {
        TypeKind::Str => "{\"type\":\"string\"}".to_string(),
        TypeKind::Bytes => "{\"type\":\"string\",\"contentEncoding\":\"base64\"}".to_string(),
        TypeKind::Array(element) => format!("{{\"type\":\"array\",\"items\":{}}}", append_type_schema(element)),
        TypeKind::Model(m) => format!("{{\"$ref\":\"#/$defs/{}\"}}", short_name(&m.name)),
        TypeKind::Union(u) => format!("{{\"$ref\":\"#/$defs/{}\"}}", short_name(&u.name)),
        TypeKind::Enum(def) => enum_schema(def),
        TypeKind::Custom => "{}".to_string(),
        TypeKind::Scalar(s) => primitive_schema(*s).to_string(),
    }
}

fn member_schema(field: &FieldDef) -> String {
    // ScribeConverter members are Primitive-kind in .NET: schema follows the
    // member type (the converter is stripped for schema purposes).
    append_type_schema(&field.ty)
}

fn object_schema(model: &ModelDef) -> String {
    let fields = sort_fields(&model.fields);
    let mut out = "\"type\":\"object\",\"properties\":{".to_string();
    let mut first = true;
    for field in &fields {
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(&format!("{}:{}", json_string(&field.name), member_schema(field)));
    }
    out.push('}');
    let required: Vec<&str> = fields
        .iter()
        .filter(|f| !f.optional && f.when.is_none())
        .map(|f| f.name.as_str())
        .collect();
    if !required.is_empty() {
        out.push_str(&format!(
            ",\"required\":[{}]",
            required.iter().map(|n| json_string(n)).collect::<Vec<_>>().join(",")
        ));
    }
    out
}

fn collect_defs(root: &LayoutTarget) -> Vec<LayoutTarget> {
    let mut defs: Vec<LayoutTarget> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    fn visit_case(model: &ModelDef, defs: &mut Vec<LayoutTarget>, seen: &mut Vec<String>) {
        if !seen.contains(&model.name) {
            seen.push(model.name.clone());
            defs.push(LayoutTarget::Model(model.clone()));
            for field in &model.fields {
                visit_type(&field.ty, defs, seen);
            }
        }
    }
    fn visit_type(t: &TypeOptions, defs: &mut Vec<LayoutTarget>, seen: &mut Vec<String>) {
        if let TypeKind::Union(u) = &t.kind {
            if !seen.contains(&u.name) {
                seen.push(u.name.clone());
                defs.push(LayoutTarget::Union((**u).clone()));
            }
            let mut cases = u.cases.clone();
            cases.sort_by_key(|(tag, _)| *tag);
            for (_tag, case_model) in &cases {
                visit_case(case_model, defs, seen);
            }
            return;
        }
        if let Some(nested) = nested_model_of(t) {
            visit_case(&nested, defs, seen);
        }
    }
    match root {
        LayoutTarget::Union(union) => {
            for (_tag, case_model) in sorted_cases(union) {
                visit_case(&case_model, &mut defs, &mut seen);
            }
        }
        LayoutTarget::Model(model) => {
            for field in &model.fields {
                visit_type(&field.ty, &mut defs, &mut seen);
            }
        }
    }
    defs
}

/// JSON Schema (draft 2020-12) of the model's JSON projection, compact form.
/// Nested models land in `$defs`; union roots export as `oneOf` $refs.
pub fn to_json_schema(target: &LayoutTarget) -> String {
    let defs = collect_defs(target);
    let mut out = format!(
        "{{\"$schema\":\"https://json-schema.org/draft/2020-12/schema\",\"$id\":\"https://streamscribe/{}\",\"title\":{};",
        target.name(),
        json_string(short_name(target.name()))
    );
    match target {
        LayoutTarget::Union(union) => {
            out.push_str(&format!(
                "\"oneOf\":[{}]",
                sorted_cases(union)
                    .iter()
                    .map(|(_t, m)| format!("{{\"$ref\":\"#/$defs/{}\"}}", short_name(&m.name)))
                    .collect::<Vec<_>>()
                    .join(",")
            ));
        }
        LayoutTarget::Model(model) => out.push_str(&object_schema(model)),
    }
    if !defs.is_empty() {
        let mut ordered = defs.clone();
        ordered.sort_by(|a, b| a.name().cmp(b.name()));
        out.push_str(",\"$defs\":{");
        out.push_str(
            &ordered
                .iter()
                .map(|m| {
                    let body = match m {
                        LayoutTarget::Union(_) => "\"type\":\"object\",\"properties\":{}".to_string(),
                        LayoutTarget::Model(model) => object_schema(model),
                    };
                    format!("{}:{{{}}}", json_string(short_name(m.name())), body)
                })
                .collect::<Vec<_>>()
                .join(","),
        );
        out.push('}');
    }
    out.push('}');
    out
}

// ---------------------------------------------------------------------------
// collectOrdered / collectEnums (shared by the text exporters)
// ---------------------------------------------------------------------------

fn collect_ordered(root: &LayoutTarget) -> Vec<LayoutTarget> {
    let mut ordered: Vec<LayoutTarget> = vec![root.clone()];
    let mut seen: Vec<String> = vec![root.name().to_string()];
    fn visit_case(model: &ModelDef, ordered: &mut Vec<LayoutTarget>, seen: &mut Vec<String>) {
        if !seen.contains(&model.name) {
            seen.push(model.name.clone());
            ordered.push(LayoutTarget::Model(model.clone()));
            for field in sort_fields(&model.fields) {
                visit_type(&field.ty, ordered, seen);
            }
        }
    }
    fn visit_type(t: &TypeOptions, ordered: &mut Vec<LayoutTarget>, seen: &mut Vec<String>) {
        if let TypeKind::Union(u) = &t.kind {
            if !seen.contains(&u.name) {
                seen.push(u.name.clone());
                ordered.push(LayoutTarget::Union((**u).clone()));
                let mut cases = u.cases.clone();
                cases.sort_by_key(|(tag, _)| *tag);
                for (_tag, case_model) in &cases {
                    visit_case(case_model, ordered, seen);
                }
            }
            return;
        }
        if let Some(nested) = nested_model_of(t) {
            visit_case(&nested, ordered, seen);
        }
    }
    match root {
        LayoutTarget::Union(union) => {
            for (_tag, case_model) in sorted_cases(union) {
                visit_case(&case_model, &mut ordered, &mut seen);
            }
        }
        LayoutTarget::Model(model) => {
            for field in sort_fields(&model.fields) {
                visit_type(&field.ty, &mut ordered, &mut seen);
            }
        }
    }
    ordered
}

fn collect_enums(models: &[LayoutTarget]) -> Vec<(String, EnumDef)> {
    let mut by_name: Vec<(String, EnumDef)> = Vec::new();
    fn visit_type(t: &TypeOptions, by_name: &mut Vec<(String, EnumDef)>) {
        if let TypeKind::Enum(def) = &t.kind {
            if !def.name.is_empty() && !by_name.iter().any(|(n, _)| n == &def.name) {
                by_name.push((def.name.clone(), (**def).clone()));
            }
        }
        if let TypeKind::Array(element) = &t.kind {
            visit_type(element, by_name);
        }
    }
    for model in models {
        if let LayoutTarget::Model(m) = model {
            for field in &m.fields {
                visit_type(&field.ty, &mut by_name);
            }
        }
    }
    by_name.sort_by(|a, b| a.0.cmp(&b.0));
    by_name
}

fn is_optional_field(field: &FieldDef) -> bool {
    field.optional || field.when.is_some()
}

fn enum_pairs(def: &EnumDef) -> Vec<(String, i128)> {
    let mut pairs: Vec<(String, i128)> = def.values.iter().map(|(k, v)| (k.clone(), *v)).collect();
    pairs.sort_by_key(|(_, v)| *v);
    pairs
}

// ---------------------------------------------------------------------------
// TypeScript interfaces
// ---------------------------------------------------------------------------

fn primitive_ts_type(scalar: ScalarType) -> &'static str {
    match scalar {
        ScalarType::Bool => "boolean",
        ScalarType::Char
        | ScalarType::Guid
        | ScalarType::DateTime
        | ScalarType::DateTimeOffset
        | ScalarType::TimeSpan => "string",
        ScalarType::Int64 | ScalarType::UInt64 => "bigint",
        _ => "number",
    }
}

fn ts_type_of(t: &TypeOptions) -> String {
    match &t.kind {
        TypeKind::Str => "string".to_string(),
        TypeKind::Bytes => "Uint8Array".to_string(),
        TypeKind::Array(element) => format!("{}[]", ts_type_of(element)),
        TypeKind::Model(m) => short_name(&m.name).to_string(),
        TypeKind::Union(u) => short_name(&u.name).to_string(),
        TypeKind::Enum(def) => {
            if def.name.is_empty() {
                "number".to_string()
            } else {
                short_name(&def.name).to_string()
            }
        }
        TypeKind::Custom => "unknown".to_string(),
        TypeKind::Scalar(s) => primitive_ts_type(*s).to_string(),
    }
}

/// TypeScript source: one `export interface` per model, one `export type`
/// per union root and per named enum.
pub fn to_type_script(target: &LayoutTarget) -> String {
    let ordered = collect_ordered(target);
    let mut out = String::new();
    for entry in &ordered {
        match entry {
            LayoutTarget::Union(union) => {
                out.push_str(&format!(
                    "export type {} = {};\n",
                    short_name(&union.name),
                    sorted_cases(union)
                        .iter()
                        .map(|(_t, m)| short_name(&m.name).to_string())
                        .collect::<Vec<_>>()
                        .join(" | ")
                ));
            }
            LayoutTarget::Model(model) => {
                out.push_str(&format!("export interface {} {{\n", short_name(&model.name)));
                for field in sort_fields(&model.fields) {
                    let mark = if is_optional_field(&field) { "?" } else { "" };
                    out.push_str(&format!("  {}{}: {};\n", field.name, mark, ts_type_of(&field.ty)));
                }
                out.push_str("}\n");
            }
        }
    }
    for (name, def) in collect_enums(&ordered) {
        let values = enum_values(&def);
        if values.is_empty() {
            out.push_str(&format!("export type {} = number;\n", short_name(&name)));
        } else {
            out.push_str(&format!(
                "export type {} = {};\n",
                short_name(&name),
                values.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(" | ")
            ));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Shared language type mapping (python/go/rust/dart/kotlin DTOs)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lang {
    Python,
    Go,
    Rust,
    Dart,
    Kotlin,
}

fn lang_primitive(lang: Lang, scalar: ScalarType, enum_name: Option<&str>) -> String {
    if let Some(name) = enum_name {
        return short_name(name).to_string();
    }
    let s = scalar.as_str();
    match lang {
        Lang::Python => match scalar {
            ScalarType::Bool => "bool".into(),
            ScalarType::Float16 | ScalarType::Float32 | ScalarType::Float64 | ScalarType::Decimal => "float".into(),
            ScalarType::Char | ScalarType::Guid | ScalarType::DateTime | ScalarType::DateTimeOffset | ScalarType::TimeSpan => "str".into(),
            _ => "int".into(),
        },
        Lang::Go => match s {
            "bool" => "bool".into(),
            "char" | "guid" | "datetime" | "datetimeoffset" | "timespan" => "string".into(),
            "byte" => "uint8".into(),
            "sbyte" => "int8".into(),
            "int16" => "int16".into(),
            "uint16" => "uint16".into(),
            "uint32" => "uint32".into(),
            "int64" => "int64".into(),
            "uint64" => "uint64".into(),
            "float16" | "float32" => "float32".into(),
            "float64" | "decimal" => "float64".into(),
            _ => "int32".into(),
        },
        Lang::Rust => match s {
            "bool" => "bool".into(),
            "char" | "guid" | "datetime" | "datetimeoffset" | "timespan" => "String".into(),
            "byte" => "u8".into(),
            "sbyte" => "i8".into(),
            "int16" => "i16".into(),
            "uint16" => "u16".into(),
            "uint32" => "u32".into(),
            "int64" => "i64".into(),
            "uint64" => "u64".into(),
            "float16" | "float32" => "f32".into(),
            "float64" | "decimal" => "f64".into(),
            _ => "i32".into(),
        },
        Lang::Dart => match scalar {
            ScalarType::Bool => "bool".into(),
            ScalarType::Char | ScalarType::Guid | ScalarType::DateTime | ScalarType::DateTimeOffset | ScalarType::TimeSpan => "String".into(),
            ScalarType::Float16 | ScalarType::Float32 | ScalarType::Float64 | ScalarType::Decimal => "double".into(),
            _ => "int".into(),
        },
        Lang::Kotlin => match s {
            "bool" => "Boolean".into(),
            "char" | "guid" | "datetime" | "datetimeoffset" | "timespan" => "String".into(),
            "byte" => "UByte".into(),
            "sbyte" => "Byte".into(),
            "int16" => "Short".into(),
            "uint16" => "UShort".into(),
            "uint32" => "UInt".into(),
            "int64" => "Long".into(),
            "uint64" => "ULong".into(),
            "float16" | "float32" => "Float".into(),
            "float64" | "decimal" => "Double".into(),
            _ => "Int".into(),
        },
    }
}

fn lang_type(lang: Lang, t: &TypeOptions) -> String {
    match &t.kind {
        TypeKind::Str => match lang {
            Lang::Python => "str".into(),
            Lang::Go => "string".into(),
            _ => "String".into(),
        },
        TypeKind::Bytes => match lang {
            Lang::Python => "bytes".into(),
            Lang::Go => "[]byte".into(),
            Lang::Rust => "Vec<u8>".into(),
            Lang::Dart => "Uint8List".into(),
            Lang::Kotlin => "ByteArray".into(),
        },
        TypeKind::Array(element) => {
            let el = lang_type(lang, element);
            match lang {
                Lang::Python => format!("list[{el}]"),
                Lang::Go => format!("[]{el}"),
                Lang::Rust => format!("Vec<{el}>"),
                _ => format!("List<{el}>"),
            }
        }
        TypeKind::Model(m) => short_name(&m.name).to_string(),
        TypeKind::Union(u) => short_name(&u.name).to_string(),
        TypeKind::Enum(def) => lang_primitive(
            lang,
            def.underlying,
            if def.name.is_empty() { None } else { Some(&def.name) },
        ),
        TypeKind::Custom => lang_primitive(lang, ScalarType::Int32, None),
        TypeKind::Scalar(s) => lang_primitive(lang, *s, None),
    }
}

/// Python source: one `@dataclass` per model, one `IntEnum` per enum.
pub fn to_python(target: &LayoutTarget) -> String {
    let ordered = collect_ordered(target);
    let enums = collect_enums(&ordered);
    let needs_optional = ordered.iter().any(|e| match e {
        LayoutTarget::Model(m) => sort_fields(&m.fields).iter().any(is_optional_field),
        _ => false,
    });
    let needs_union = ordered.iter().any(|e| matches!(e, LayoutTarget::Union(_)));
    let mut out = String::new();
    out.push_str("# Generated by ScribeSchema.ToPython — describes the JSON projection, not the wire bytes.\n");
    out.push_str("# Optional members (Optional / When) are Optional[...] with no default: pass None explicitly when constructing.\n");
    out.push_str("from __future__ import annotations\n\n");
    if ordered.iter().any(|e| matches!(e, LayoutTarget::Model(_))) {
        out.push_str("from dataclasses import dataclass\n");
    }
    if !enums.is_empty() {
        out.push_str("from enum import IntEnum\n");
    }
    let mut typing: Vec<&str> = Vec::new();
    if needs_optional {
        typing.push("Optional");
    }
    if needs_union {
        typing.push("Union");
    }
    if !typing.is_empty() {
        out.push_str(&format!("from typing import {}\n", typing.join(", ")));
    }
    out.push('\n');
    for entry in &ordered {
        match entry {
            LayoutTarget::Union(union) => {
                out.push_str(&format!(
                    "{} = Union[{}]\n\n",
                    short_name(&union.name),
                    sorted_cases(union)
                        .iter()
                        .map(|(_t, m)| short_name(&m.name).to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            LayoutTarget::Model(model) => {
                out.push_str("@dataclass\n");
                out.push_str(&format!("class {}:\n", short_name(&model.name)));
                let fields = sort_fields(&model.fields);
                if fields.is_empty() {
                    out.push_str("    pass\n");
                }
                for field in &fields {
                    let mut ft = lang_type(Lang::Python, &field.ty);
                    if is_optional_field(field) {
                        ft = format!("Optional[{ft}]");
                    }
                    out.push_str(&format!("    {}: {}\n", field.name, ft));
                }
                out.push('\n');
            }
        }
    }
    for (name, def) in &enums {
        out.push_str(&format!("class {}(IntEnum):\n", short_name(name)));
        let pairs = enum_pairs(def);
        if pairs.is_empty() {
            out.push_str("    pass\n");
        }
        for (n, v) in pairs {
            out.push_str(&format!("    {n} = {v}\n"));
        }
        out.push('\n');
    }
    out
}

/// Go source in package schema: one struct per model, typed constants per enum.
pub fn to_go(target: &LayoutTarget) -> String {
    let ordered = collect_ordered(target);
    let enums = collect_enums(&ordered);
    let mut out = String::new();
    out.push_str("// Code generated by ScribeSchema.ToGo — describes the JSON projection, not the wire bytes. DO NOT EDIT.\n");
    out.push_str("package schema\n\n");
    for entry in &ordered {
        match entry {
            LayoutTarget::Union(union) => {
                out.push_str(&format!(
                    "// {} is a union of: {}. On the wire it is discriminated by tag; there is no single Go type.\n",
                    short_name(&union.name),
                    sorted_cases(union)
                        .iter()
                        .map(|(_t, m)| short_name(&m.name).to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                out.push_str(&format!("type {} interface{{}}\n\n", short_name(&union.name)));
            }
            LayoutTarget::Model(model) => {
                out.push_str(&format!("type {} struct {{\n", short_name(&model.name)));
                for field in sort_fields(&model.fields) {
                    let optional = is_optional_field(&field);
                    let mut ft = lang_type(Lang::Go, &field.ty);
                    if optional {
                        ft = format!("*{ft}");
                    }
                    out.push_str(&format!(
                        "\t{} {} `json:\"{}{}\"`\n",
                        field.name,
                        ft,
                        field.name,
                        if optional { ",omitempty" } else { "" }
                    ));
                }
                out.push_str("}\n\n");
            }
        }
    }
    for (name, def) in &enums {
        let en = short_name(name).to_string();
        out.push_str(&format!("type {} {}\n", en, lang_primitive(Lang::Go, def.underlying, None)));
        out.push_str("const (\n");
        for (n, v) in enum_pairs(def) {
            out.push_str(&format!("\t{}{} {} = {}\n", en, n, en, v));
        }
        out.push_str(")\n\n");
    }
    out
}

/// Rust source: serde structs per model, repr enums per enum.
pub fn to_rust(target: &LayoutTarget) -> String {
    let ordered = collect_ordered(target);
    let enums = collect_enums(&ordered);
    let mut out = String::new();
    out.push_str("// Code generated by ScribeSchema.ToRust — describes the JSON projection, not the wire bytes. DO NOT EDIT.\n");
    out.push_str("use serde::{Deserialize, Serialize};\n\n");
    for entry in &ordered {
        match entry {
            LayoutTarget::Union(union) => {
                out.push_str("#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]\n");
                out.push_str("#[serde(untagged)]\n");
                out.push_str(&format!("pub enum {} {{\n", short_name(&union.name)));
                for (_t, m) in sorted_cases(union) {
                    let cn = short_name(&m.name);
                    out.push_str(&format!("    {cn}(Box<{cn}>),\n"));
                }
                out.push_str("}\n\n");
            }
            LayoutTarget::Model(model) => {
                out.push_str("#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]\n");
                out.push_str("#[allow(non_snake_case)]\n");
                out.push_str(&format!("pub struct {} {{\n", short_name(&model.name)));
                for field in sort_fields(&model.fields) {
                    let mut ft = lang_type(Lang::Rust, &field.ty);
                    if is_optional_field(&field) {
                        ft = format!("Option<{ft}>");
                    }
                    out.push_str(&format!("    pub {}: {},\n", field.name, ft));
                }
                out.push_str("}\n\n");
            }
        }
    }
    for (name, def) in &enums {
        out.push_str("#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]\n");
        out.push_str(&format!("#[repr({})]\n", lang_primitive(Lang::Rust, def.underlying, None)));
        out.push_str(&format!("pub enum {} {{\n", short_name(name)));
        for (n, v) in enum_pairs(def) {
            out.push_str(&format!("    {n} = {v},\n"));
        }
        out.push_str("}\n\n");
    }
    out
}

fn dart_from_json_expr(field: &FieldDef, expr: &str, optional: bool) -> String {
    let core: String = match &field.ty.kind {
        TypeKind::Str => format!("{expr} as String"),
        TypeKind::Bytes => format!("Uint8List.fromList(({expr} as List<dynamic>).cast<int>())"),
        TypeKind::Array(element) => match &element.kind {
            TypeKind::Model(m) => format!(
                "({expr} as List<dynamic>).map((e) => {}.fromJson(e as Map<String, dynamic>)).toList()",
                short_name(&m.name)
            ),
            TypeKind::Enum(def) if !def.name.is_empty() => format!(
                "({expr} as List<dynamic>).map((e) => {}.values.firstWhere((v) => v.value == e as int)).toList()",
                short_name(&def.name)
            ),
            _ => format!("({expr} as List<dynamic>).cast<{}>().toList()", lang_type(Lang::Dart, element)),
        },
        TypeKind::Model(m) => format!("{}.fromJson({expr} as Map<String, dynamic>)", short_name(&m.name)),
        TypeKind::Enum(def) if !def.name.is_empty() => {
            format!("{}.values.firstWhere((v) => v.value == {expr} as int)", short_name(&def.name))
        }
        TypeKind::Scalar(ScalarType::Float16 | ScalarType::Float32 | ScalarType::Float64 | ScalarType::Decimal) => {
            format!("({expr} as num).toDouble()")
        }
        TypeKind::Scalar(ScalarType::Bool) => format!("{expr} as bool"),
        TypeKind::Scalar(ScalarType::Char | ScalarType::Guid | ScalarType::DateTime | ScalarType::DateTimeOffset | ScalarType::TimeSpan) => {
            format!("{expr} as String")
        }
        _ => format!("{expr} as int"),
    };
    if optional {
        format!("{expr} == null ? null : {core}")
    } else {
        core
    }
}

/// Dart source: one class with fromJson/toJson per model.
pub fn to_dart(target: &LayoutTarget) -> String {
    let ordered = collect_ordered(target);
    let enums = collect_enums(&ordered);
    let mut out = String::new();
    out.push_str("// Code generated by ScribeSchema.ToDart — describes the JSON projection, not the wire bytes. DO NOT EDIT.\n");
    let needs_bytes = ordered.iter().any(|e| match e {
        LayoutTarget::Model(m) => sort_fields(&m.fields).iter().any(|f| matches!(f.ty.kind, TypeKind::Bytes)),
        _ => false,
    });
    if needs_bytes {
        out.push_str("import 'dart:typed_data';\n");
    }
    out.push('\n');
    for entry in &ordered {
        match entry {
            LayoutTarget::Union(union) => {
                out.push_str(&format!(
                    "// {} is a union of: {}. On the wire it is discriminated by tag; there is no single Dart type.\n",
                    short_name(&union.name),
                    sorted_cases(union)
                        .iter()
                        .map(|(_t, m)| short_name(&m.name).to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                out.push_str(&format!("typedef {} = Object;\n\n", short_name(&union.name)));
            }
            LayoutTarget::Model(model) => {
                let name = short_name(&model.name).to_string();
                let fields = sort_fields(&model.fields);
                out.push_str(&format!("class {name} {{\n"));
                for field in &fields {
                    let mut ft = lang_type(Lang::Dart, &field.ty);
                    if is_optional_field(field) {
                        ft.push('?');
                    }
                    out.push_str(&format!("  final {ft} {};\n", field.name));
                }
                let params = fields
                    .iter()
                    .map(|f| {
                        if is_optional_field(f) {
                            format!("this.{}", f.name)
                        } else {
                            format!("required this.{}", f.name)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push_str(&format!("  const {name}({{{params}}});\n\n"));
                out.push_str(&format!("  factory {name}.fromJson(Map<String, dynamic> json) =>\n"));
                let args = fields
                    .iter()
                    .map(|f| format!(
                        "{}: {}",
                        f.name,
                        dart_from_json_expr(f, &format!("json['{}']", f.name), is_optional_field(f))
                    ))
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push_str(&format!("      {name}({args});\n\n"));
                out.push_str("  Map<String, dynamic> toJson() => <String, dynamic>{\n");
                for field in &fields {
                    let v = if matches!(field.ty.kind, TypeKind::Enum(_)) {
                        format!("{}.value", field.name)
                    } else {
                        field.name.clone()
                    };
                    out.push_str(&format!("        '{}': {},\n", field.name, v));
                }
                out.push_str("      };\n");
                out.push_str("}\n\n");
            }
        }
    }
    for (name, def) in &enums {
        let en = short_name(name).to_string();
        out.push_str(&format!("enum {en} {{\n"));
        for (n, _v) in enum_pairs(def) {
            out.push_str(&format!("  {n},\n"));
        }
        out.push_str("}\n");
        out.push_str(&format!("extension {en}Value on {en} {{\n"));
        out.push_str("  int get value => switch (this) {\n");
        for (n, v) in enum_pairs(def) {
            out.push_str(&format!("        {en}.{n} => {v},\n"));
        }
        out.push_str("      };\n");
        out.push_str("}\n\n");
    }
    out
}

/// Kotlin source: kotlinx.serialization data classes.
pub fn to_kotlin(target: &LayoutTarget) -> String {
    let ordered = collect_ordered(target);
    let enums = collect_enums(&ordered);
    let mut out = String::new();
    out.push_str("// Code generated by ScribeSchema.ToKotlin — describes the JSON projection, not the wire bytes. DO NOT EDIT.\n");
    out.push_str("import kotlinx.serialization.Serializable\n\n");
    for entry in &ordered {
        match entry {
            LayoutTarget::Union(union) => {
                out.push_str(&format!(
                    "// {} is a union of: {}. On the wire it is discriminated by tag; there is no single Kotlin type.\n",
                    short_name(&union.name),
                    sorted_cases(union)
                        .iter()
                        .map(|(_t, m)| short_name(&m.name).to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                out.push_str(&format!("typealias {} = Any\n\n", short_name(&union.name)));
            }
            LayoutTarget::Model(model) => {
                out.push_str("@Serializable\n");
                out.push_str(&format!("data class {}(\n", short_name(&model.name)));
                for field in sort_fields(&model.fields) {
                    let optional = is_optional_field(&field);
                    let ft = lang_type(Lang::Kotlin, &field.ty);
                    let suffix = if optional {
                        "? = null"
                    } else if matches!(field.ty.kind, TypeKind::Array(_)) {
                        " = emptyList()"
                    } else {
                        ""
                    };
                    out.push_str(&format!("    val {}: {}{},\n", field.name, ft, suffix));
                }
                out.push_str(")\n\n");
            }
        }
    }
    for (name, def) in &enums {
        out.push_str("@Serializable\n");
        out.push_str(&format!("enum class {}(val value: Int) {{\n", short_name(name)));
        for (n, v) in enum_pairs(def) {
            out.push_str(&format!("    {n}({v}),\n"));
        }
        out.push_str("}\n\n");
    }
    out
}

// ---------------------------------------------------------------------------
// C# annotated models + proto3
// ---------------------------------------------------------------------------

fn csharp_primitive(scalar: ScalarType) -> &'static str {
    match scalar {
        ScalarType::Bool => "bool",
        ScalarType::Byte => "byte",
        ScalarType::SByte => "sbyte",
        ScalarType::Int16 => "short",
        ScalarType::UInt16 => "ushort",
        ScalarType::Int32 => "int",
        ScalarType::UInt32 => "uint",
        ScalarType::Int64 => "long",
        ScalarType::UInt64 => "ulong",
        ScalarType::Float16 => "Half",
        ScalarType::Float32 => "float",
        ScalarType::Float64 => "double",
        ScalarType::Decimal => "decimal",
        ScalarType::Char => "char",
        ScalarType::Guid => "Guid",
        ScalarType::DateTime => "DateTime",
        ScalarType::DateTimeOffset => "DateTimeOffset",
        ScalarType::TimeSpan => "TimeSpan",
    }
}

fn csharp_type(t: &TypeOptions) -> String {
    match &t.kind {
        TypeKind::Str => "string".to_string(),
        TypeKind::Bytes => "byte[]".to_string(),
        TypeKind::Array(element) => {
            let el = csharp_type(element);
            if t.collection == CollectionKind::List {
                format!("List<{el}>")
            } else {
                format!("{el}[]")
            }
        }
        TypeKind::Model(m) => short_name(&m.name).to_string(),
        TypeKind::Union(u) => short_name(&u.name).to_string(),
        TypeKind::Enum(def) => {
            if def.name.is_empty() {
                csharp_primitive(def.underlying).to_string()
            } else {
                short_name(&def.name).to_string()
            }
        }
        TypeKind::Custom => "int".to_string(),
        TypeKind::Scalar(s) => csharp_primitive(*s).to_string(),
    }
}

fn csharp_field_attr(field: &FieldDef) -> String {
    let mut parts: Vec<String> = vec![field.order.to_string()];
    if let Some(width) = field.bit_width {
        if let Some(offset) = field.bit_offset {
            if offset != 0 {
                parts.push(format!("BitOffset = {offset}"));
            }
        }
        parts.push(format!("BitWidth = {width}"));
    }
    if let Some(when) = &field.when {
        if when.contains("==") || when.contains("!=") {
            parts.push(format!("When = \"{}\"", when.replace('\\', "\\\\").replace('"', "\\\"")));
        } else {
            parts.push(format!("When = nameof({when})"));
        }
    }
    if let Some(source) = &field.count_from {
        parts.push(format!("CountFrom = nameof({source})"));
    }
    if field.optional {
        parts.push("Optional = true".to_string());
    }
    if field.pad_after != 0 {
        parts.push(format!("PadAfter = {}", field.pad_after));
    }
    if let Some(fixed) = field.ty.fixed_length {
        if fixed != 0 {
            parts.push(format!("FixedLength = {fixed}"));
        }
    }
    match field.ty.format {
        IntFormat::Default => {}
        f => parts.push(format!("Format = ScribeFormat.{}", format_name_of(f))),
    }
    if let Some(prefix) = field.ty.length_prefix {
        let name = match prefix {
            ScribeLengthPrefix::None => "None",
            ScribeLengthPrefix::U8 => "U8",
            ScribeLengthPrefix::U16 => "U16",
            ScribeLengthPrefix::U32 => "U32",
            ScribeLengthPrefix::VarUInt32 => "VarUInt32",
        };
        parts.push(format!("LengthPrefix = ScribeLengthPrefix.{name}"));
    }
    if let Some(encoding) = field.ty.text_encoding {
        let name = match encoding {
            ScribeTextEncoding::Ascii => Some("Ascii"),
            ScribeTextEncoding::Latin1 => Some("Latin1"),
            ScribeTextEncoding::Utf16Le => Some("Utf16"),
            ScribeTextEncoding::Utf16Be => Some("Utf16BE"),
            ScribeTextEncoding::Utf8 => None,
        };
        if let Some(n) = name {
            parts.push(format!("TextEncoding = ScribeTextEncoding.{n}"));
        }
    }
    format!("[ScribeField({})]", parts.join(", "))
}

fn format_name_of(format: IntFormat) -> &'static str {
    match format {
        IntFormat::Default => "Default",
        IntFormat::UInt24 => "UInt24",
        IntFormat::Int24 => "Int24",
        IntFormat::UInt48 => "UInt48",
        IntFormat::Int48 => "Int48",
        IntFormat::VarUInt32 => "VarUInt32",
        IntFormat::VarInt32 => "VarInt32",
        IntFormat::SevenBit => "SevenBit",
    }
}

/// C# annotated model classes (mirrors `ScribeSchema.ToCSharp`).
pub fn to_csharp(target: &LayoutTarget) -> String {
    let ordered = collect_ordered(target);
    let enums = collect_enums(&ordered);
    let mut out = String::new();
    out.push_str("// Code generated by ScribeSchema.ToCSharp — annotated model classes mirroring the StreamScribe wire layout. DO NOT EDIT.\n");
    out.push_str("using System;\nusing System.Collections.Generic;\nusing StreamScribe.Serialization;\n\n");
    for entry in &ordered {
        match entry {
            LayoutTarget::Union(union) => {
                out.push_str("[ScribeSerializable]\n");
                for (tag, model) in sorted_cases(union) {
                    out.push_str(&format!("[ScribeUnionCase({}, typeof({}))]\n", tag, short_name(&model.name)));
                }
                out.push_str(&format!("public abstract partial class {}\n{{\n}}\n\n", short_name(&union.name)));
            }
            LayoutTarget::Model(model) => {
                out.push_str("[ScribeSerializable]\n");
                out.push_str(&format!("public sealed partial class {}\n{{\n", short_name(&model.name)));
                for field in sort_fields(&model.fields) {
                    let init = match &field.ty.kind {
                        TypeKind::Str => " = \"\";",
                        TypeKind::Bytes => " = [];",
                        TypeKind::Model(_) => " = new();",
                        TypeKind::Array(_) => {
                            if field.ty.collection == CollectionKind::List {
                                " = new();"
                            } else {
                                " = [];"
                            }
                        }
                        _ => "",
                    };
                    out.push_str(&format!(
                        "    {} public {} {} {{ get; set; }}{}\n",
                        csharp_field_attr(&field),
                        csharp_type(&field.ty),
                        field.name,
                        init
                    ));
                }
                out.push_str("}\n\n");
            }
        }
    }
    for (name, def) in &enums {
        out.push_str(&format!("public enum {}\n{{\n", short_name(name)));
        for (n, v) in enum_pairs(def) {
            out.push_str(&format!("    {n} = {v},\n"));
        }
        out.push_str("}\n\n");
    }
    out
}

fn proto_primitive(scalar: ScalarType) -> &'static str {
    match scalar {
        ScalarType::Bool => "bool",
        ScalarType::SByte | ScalarType::Int16 | ScalarType::Int32 => "int32",
        ScalarType::Byte | ScalarType::UInt16 | ScalarType::UInt32 | ScalarType::Char => "uint32",
        ScalarType::Int64 => "int64",
        ScalarType::UInt64 => "uint64",
        ScalarType::Float16 | ScalarType::Float32 => "float",
        ScalarType::Float64 => "double",
        _ => "string",
    }
}

fn proto_type(t: &TypeOptions) -> String {
    match &t.kind {
        TypeKind::Str => "string".to_string(),
        TypeKind::Bytes => "bytes".to_string(),
        TypeKind::Array(element) => proto_type(element),
        TypeKind::Model(m) => short_name(&m.name).to_string(),
        TypeKind::Union(u) => short_name(&u.name).to_string(),
        TypeKind::Enum(def) => {
            if def.name.is_empty() {
                proto_primitive(def.underlying).to_string()
            } else {
                short_name(&def.name).to_string()
            }
        }
        TypeKind::Custom => "int32".to_string(),
        TypeKind::Scalar(s) => proto_primitive(*s).to_string(),
    }
}

/// Proto3 schema (mirrors `ScribeSchema.ToProto`).
pub fn to_proto(target: &LayoutTarget) -> String {
    let ordered = collect_ordered(target);
    let enums = collect_enums(&ordered);
    let mut out = String::new();
    out.push_str("syntax = \"proto3\";\n\n");
    out.push_str("// Code generated by ScribeSchema.ToProto — describes the field layout, not the StreamScribe wire bytes (which are not protobuf encoding). DO NOT EDIT.\n\n");
    for entry in &ordered {
        match entry {
            LayoutTarget::Union(union) => {
                let union_name = short_name(&union.name).to_string();
                let cases = sorted_cases(union);
                for (_t, m) in &cases {
                    let cn = short_name(&m.name);
                    out.push_str(&format!("message {union_name}_{cn} {{\n  {cn} {cn} = 1;\n}}\n\n"));
                }
                out.push_str(&format!("message {union_name} {{\n  oneof value {{\n"));
                for (i, (_t, m)) in cases.iter().enumerate() {
                    let cn = short_name(&m.name);
                    out.push_str(&format!("    {union_name}_{cn} {cn} = {};\n", i + 1));
                }
                out.push_str("  }\n}\n\n");
            }
            LayoutTarget::Model(model) => {
                out.push_str(&format!("message {} {{\n", short_name(&model.name)));
                for (i, field) in sort_fields(&model.fields).iter().enumerate() {
                    let repeated = matches!(field.ty.kind, TypeKind::Array(_));
                    let optional = is_optional_field(field)
                        && !matches!(field.ty.kind, TypeKind::Array(_) | TypeKind::Model(_) | TypeKind::Union(_));
                    let mut line = "  ".to_string();
                    if repeated {
                        line.push_str("repeated ");
                    } else if optional {
                        line.push_str("optional ");
                    }
                    line.push_str(&format!("{} {} = {};", proto_type(&field.ty), field.name, i + 1));
                    if let Some(when) = &field.when {
                        let source: String = when.chars().take_while(|c| *c != '=' && *c != '!').collect();
                        line.push_str(&format!(" // present when {}", source.trim()));
                    } else if let Some(width) = field.bit_width {
                        line.push_str(&format!(
                            " // bit field at offset {}, width {} (packed on the StreamScribe wire)",
                            field.bit_offset.unwrap_or(0),
                            width
                        ));
                    }
                    out.push_str(&line);
                    out.push('\n');
                }
                out.push_str("}\n\n");
            }
        }
    }
    for (name, def) in &enums {
        let en = short_name(name).to_string();
        let pairs = enum_pairs(def);
        out.push_str(&format!("enum {en} {{\n"));
        if !pairs.iter().any(|(_n, v)| *v == 0) {
            out.push_str(&format!("  {en}_UNSPECIFIED = 0;\n"));
        }
        for (n, v) in pairs {
            out.push_str(&format!("  {n} = {v};\n"));
        }
        out.push_str("}\n\n");
    }
    out
}

// ---------------------------------------------------------------------------
// Annotated model definitions (TS defineModel / Python @scribe_model / Go tags)
// ---------------------------------------------------------------------------

fn ts_scalar_name(t: &TypeOptions) -> String {
    match &t.kind {
        TypeKind::Scalar(s) => s.as_str().to_string(),
        TypeKind::Str => "string".to_string(),
        TypeKind::Bytes => "bytes".to_string(),
        TypeKind::Enum(_) => "enum".to_string(),
        TypeKind::Model(_) => "model".to_string(),
        TypeKind::Union(_) => "union".to_string(),
        TypeKind::Array(_) => "array".to_string(),
        TypeKind::Custom => "custom".to_string(),
    }
}

fn ts_model_enum_literal(def: &EnumDef) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !def.name.is_empty() {
        parts.push(format!("name: '{}'", short_name(&def.name)));
    }
    parts.push(format!("underlying: '{}'", def.underlying.as_str()));
    let entries: Vec<String> = enum_pairs(def)
        .iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect();
    parts.push(format!("values: {{ {} }}", entries.join(", ")));
    format!("{{ {} }}", parts.join(", "))
}

fn ts_model_element_options(t: Option<&TypeOptions>) -> String {
    let el = match t {
        Some(e) => e.clone(),
        None => TypeOptions::scalar(ScalarType::Int32),
    };
    match &el.kind {
        TypeKind::Enum(def) => format!("{{ type: 'enum', enumType: {} }}", ts_model_enum_literal(def)),
        TypeKind::Model(m) => format!("{{ type: 'model', model: {} }}", short_name(&m.name)),
        TypeKind::Union(u) => format!("{{ type: 'union', union: {} }}", short_name(&u.name)),
        TypeKind::Array(inner) => format!("{{ type: 'array', element: {} }}", ts_model_element_options(Some(inner))),
        _ => format!("{{ type: '{}' }}", ts_scalar_name(&el)),
    }
}

fn ts_model_field_parts(field: &FieldDef) -> Vec<String> {
    let mut parts: Vec<String> = vec![format!("name: '{}'", field.name), format!("order: {}", field.order)];
    match &field.ty.kind {
        TypeKind::Array(element) => {
            parts.push("type: 'array'".to_string());
            parts.push(format!("element: {}", ts_model_element_options(Some(element))));
            if field.ty.collection == CollectionKind::List {
                parts.push("collection: 'list'".to_string());
            }
        }
        TypeKind::Model(m) => {
            parts.push("type: 'model'".to_string());
            parts.push(format!("model: {}", short_name(&m.name)));
        }
        TypeKind::Union(u) => {
            parts.push("type: 'union'".to_string());
            parts.push(format!("union: {}", short_name(&u.name)));
        }
        TypeKind::Enum(def) => {
            parts.push("type: 'enum'".to_string());
            parts.push(format!("enumType: {}", ts_model_enum_literal(def)));
        }
        _ => parts.push(format!("type: '{}'", ts_scalar_name(&field.ty))),
    }
    if field.ty.endian == Some(Endian::Big) {
        parts.push("endian: 'big'".to_string());
    }
    if field.ty.format != IntFormat::Default {
        parts.push(format!("format: '{}'", field.ty.format.as_str()));
    }
    if let Some(p) = field.ty.length_prefix {
        parts.push(format!("lengthPrefix: '{}'", p.as_str()));
    }
    if let Some(enc) = field.ty.text_encoding {
        if enc != ScribeTextEncoding::Utf8 {
            parts.push(format!("textEncoding: '{}'", enc.as_str()));
        }
    }
    if let Some(fixed) = field.ty.fixed_length {
        if fixed != 0 {
            parts.push(format!("fixedLength: {fixed}"));
        }
    }
    if let Some(name) = &field.ty.converter_name {
        parts.push(format!("converterName: '{name}'"));
    }
    if let Some(width) = field.bit_width {
        if let Some(offset) = field.bit_offset {
            if offset != 0 {
                parts.push(format!("bitOffset: {offset}"));
            }
        }
        parts.push(format!("bitWidth: {width}"));
    }
    if let Some(source) = &field.count_from {
        parts.push(format!("countFrom: '{source}'"));
    }
    if let Some(when) = &field.when {
        parts.push(format!("when: '{}'", when.replace('\\', "\\\\").replace('\'', "\\'")));
    }
    if field.optional {
        parts.push("optional: true".to_string());
    }
    if field.pad_after != 0 {
        parts.push(format!("padAfter: {}", field.pad_after));
    }
    parts
}

/// StreamScribe `defineModel` definitions mirroring the wire layout
/// (mirrors `ScribeSchema.ToTypeScriptModel`).
pub fn to_type_script_model(target: &LayoutTarget) -> String {
    let ordered = collect_ordered(target);
    let mut out = String::new();
    out.push_str("// Code generated by ScribeSchema.ToTypeScriptModel — StreamScribe defineModel definitions mirroring the wire layout. DO NOT EDIT.\n");
    out.push_str("import { defineModel } from '@mar3ksoftware/streamscribe';\n\n");
    for entry in ordered.iter().rev() {
        match entry {
            LayoutTarget::Union(union) => {
                let cases = sorted_cases(union)
                    .iter()
                    .map(|(t, m)| format!("{}: {}", t, short_name(&m.name)))
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push_str(&format!(
                    "export const {} = {{\n  name: '{}',\n  cases: {{ {} }},\n}};\n\n",
                    short_name(&union.name),
                    short_name(&union.name),
                    cases
                ));
            }
            LayoutTarget::Model(model) => {
                out.push_str(&format!(
                    "export const {} = defineModel({{\n  name: '{}',\n  fields: [\n",
                    short_name(&model.name),
                    short_name(&model.name)
                ));
                for field in sort_fields(&model.fields) {
                    out.push_str(&format!("    {{ {} }},\n", ts_model_field_parts(&field).join(", ")));
                }
                out.push_str("  ],\n});\n\n");
            }
        }
    }
    out
}

fn py_model_annotation(t: &TypeOptions) -> String {
    match &t.kind {
        TypeKind::Str | TypeKind::Scalar(ScalarType::Char) => "str".to_string(),
        TypeKind::Bytes => "bytes".to_string(),
        TypeKind::Scalar(ScalarType::Bool) => "bool".to_string(),
        TypeKind::Array(element) => format!("list[{}]", py_model_annotation(element)),
        TypeKind::Model(m) => short_name(&m.name).to_string(),
        TypeKind::Union(u) => short_name(&u.name).to_string(),
        TypeKind::Enum(def) => {
            if def.name.is_empty() {
                "int".to_string()
            } else {
                short_name(&def.name).to_string()
            }
        }
        TypeKind::Scalar(ScalarType::Guid) => "UUID".to_string(),
        TypeKind::Scalar(ScalarType::Decimal) => "Decimal".to_string(),
        TypeKind::Scalar(ScalarType::DateTime | ScalarType::DateTimeOffset) => "datetime".to_string(),
        TypeKind::Scalar(ScalarType::Float16 | ScalarType::Float32 | ScalarType::Float64) => "float".to_string(),
        TypeKind::Custom => "object".to_string(),
        TypeKind::Scalar(_) => "int".to_string(),
    }
}

fn py_default_wire(t: &TypeOptions) -> bool {
    matches!(
        t.kind,
        TypeKind::Scalar(ScalarType::Bool)
            | TypeKind::Scalar(ScalarType::Int32)
            | TypeKind::Scalar(ScalarType::Float64)
            | TypeKind::Scalar(ScalarType::Decimal)
            | TypeKind::Scalar(ScalarType::Guid)
            | TypeKind::Scalar(ScalarType::DateTime)
            | TypeKind::Str
            | TypeKind::Bytes
    )
}

fn py_type_name(t: &TypeOptions) -> Option<String> {
    match &t.kind {
        TypeKind::Scalar(s) => Some(s.as_str().to_string()),
        TypeKind::Str => Some("string".to_string()),
        TypeKind::Bytes => Some("bytes".to_string()),
        _ => None,
    }
}

fn py_model_field_options(field: &FieldDef) -> Vec<String> {
    let mut options: Vec<String> = vec![format!("order = {}", field.order)];
    match &field.ty.kind {
        TypeKind::Array(element) => {
            let complex = matches!(
                element.kind,
                TypeKind::Model(_) | TypeKind::Union(_) | TypeKind::Enum(_) | TypeKind::Array(_)
            );
            if !complex && !py_default_wire(element) {
                if let Some(ov) = py_type_name(element) {
                    options.push(format!("element_metadata = {{\"type\": \"{ov}\"}}"));
                }
            }
            if field.ty.collection == CollectionKind::List {
                options.push("collection = \"list\"".to_string());
            }
        }
        TypeKind::Union(u) => {
            options.push("type = \"union\"".to_string());
            options.push(format!("union = {}", short_name(&u.name)));
        }
        TypeKind::Custom => options.push("type = \"custom\"".to_string()),
        TypeKind::Model(_) | TypeKind::Enum(_) => {}
        _ => {
            if !py_default_wire(&field.ty) {
                if let Some(ov) = py_type_name(&field.ty) {
                    options.push(format!("type = \"{ov}\""));
                }
            }
        }
    }
    if field.ty.endian == Some(Endian::Big) {
        options.push("endian = \"big\"".to_string());
    }
    if field.ty.format != IntFormat::Default {
        options.push(format!("format = \"{}\"", field.ty.format.as_str()));
    }
    if let Some(p) = field.ty.length_prefix {
        options.push(format!("length_prefix = \"{}\"", p.as_str()));
    }
    if let Some(enc) = field.ty.text_encoding {
        if enc != ScribeTextEncoding::Utf8 {
            options.push(format!("text_encoding = \"{}\"", enc.as_str()));
        }
    }
    if let Some(fixed) = field.ty.fixed_length {
        if fixed != 0 {
            options.push(format!("fixed_length = {fixed}"));
        }
    }
    if let Some(width) = field.bit_width {
        if let Some(offset) = field.bit_offset {
            if offset != 0 {
                options.push(format!("bit_offset = {offset}"));
            }
        }
        options.push(format!("bit_width = {width}"));
    }
    if let Some(source) = &field.count_from {
        options.push(format!("count_from = \"{source}\""));
    }
    if let Some(when) = &field.when {
        options.push(format!("when = \"{}\"", when.replace('\\', "\\\\").replace('"', "\\\"")));
    }
    if field.optional {
        options.push("optional = True".to_string());
    }
    if field.pad_after != 0 {
        options.push(format!("pad_after = {}", field.pad_after));
    }
    if let Some(name) = &field.ty.converter_name {
        options.push(format!("converter_name = \"{name}\""));
    }
    options
}

/// Python `@scribe_model` dataclasses mirroring the wire layout
/// (mirrors `ScribeSchema.ToPythonModel`).
pub fn to_python_model(target: &LayoutTarget) -> String {
    let ordered = collect_ordered(target);
    let enums = collect_enums(&ordered);
    let mut all_types: Vec<TypeOptions> = Vec::new();
    for entry in &ordered {
        if let LayoutTarget::Model(m) = entry {
            for f in sort_fields(&m.fields) {
                all_types.push(f.ty.clone());
                if let TypeKind::Array(element) = &f.ty.kind {
                    all_types.push((**element).clone());
                }
            }
        }
    }
    let has_type = |pred: &dyn Fn(&TypeOptions) -> bool| all_types.iter().any(pred);
    let needs_optional = ordered.iter().any(|e| match e {
        LayoutTarget::Model(m) => sort_fields(&m.fields).iter().any(is_optional_field),
        _ => false,
    });
    let needs_union = ordered.iter().any(|e| matches!(e, LayoutTarget::Union(_)));
    let mut out = String::new();
    out.push_str("# Generated by ScribeSchema.ToPythonModel — StreamScribe @scribe_model dataclasses mirroring the wire layout. DO NOT EDIT.\n");
    out.push_str("from __future__ import annotations\n");
    out.push_str("from dataclasses import dataclass\n");
    if has_type(&|t| matches!(t.kind, TypeKind::Scalar(ScalarType::Decimal))) {
        out.push_str("from decimal import Decimal\n");
    }
    if has_type(&|t| matches!(t.kind, TypeKind::Scalar(ScalarType::DateTime | ScalarType::DateTimeOffset))) {
        out.push_str("from datetime import datetime\n");
    }
    if !enums.is_empty() {
        out.push_str("from enum import IntEnum\n");
    }
    if needs_optional {
        out.push_str("from typing import Optional\n");
    }
    if has_type(&|t| matches!(t.kind, TypeKind::Scalar(ScalarType::Guid))) {
        out.push_str("from uuid import UUID\n");
    }
    out.push_str(&format!(
        "from streamscribe import {}\n\n",
        if needs_union {
            "define_union, scribe_field, scribe_model"
        } else {
            "scribe_field, scribe_model"
        }
    ));
    for (name, def) in &enums {
        out.push_str(&format!("class {}(IntEnum):\n", short_name(name)));
        let pairs = enum_pairs(def);
        if pairs.is_empty() {
            out.push_str("    pass\n");
        }
        for (n, v) in pairs {
            out.push_str(&format!("    {n} = {v}\n"));
        }
        out.push('\n');
    }
    for entry in ordered.iter().rev() {
        match entry {
            LayoutTarget::Union(union) => {
                let cases = sorted_cases(union)
                    .iter()
                    .map(|(t, m)| format!("{}: {}", t, short_name(&m.name)))
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push_str(&format!(
                    "{} = define_union(\"{}\", {{{}}})\n\n",
                    short_name(&union.name),
                    short_name(&union.name),
                    cases
                ));
            }
            LayoutTarget::Model(model) => {
                out.push_str("@scribe_model\n@dataclass\n");
                out.push_str(&format!("class {}:\n", short_name(&model.name)));
                for field in sort_fields(&model.fields) {
                    let mut ft = py_model_annotation(&field.ty);
                    if is_optional_field(&field) {
                        ft = format!("Optional[{ft}]");
                    }
                    out.push_str(&format!(
                        "    {}: {} = scribe_field({})\n",
                        field.name,
                        ft,
                        py_model_field_options(&field).join(", ")
                    ));
                }
                out.push('\n');
            }
        }
    }
    out
}

fn go_model_tag(field: &FieldDef) -> String {
    let mut tokens: Vec<String> = vec![field.order.to_string()];
    if let Some(width) = field.bit_width {
        if width != 0 {
            if let Some(offset) = field.bit_offset {
                if offset != 0 {
                    tokens.push(format!("bitoffset={offset}"));
                }
            }
            tokens.push(format!("bitwidth={width}"));
        }
    }
    if let Some(when) = &field.when {
        tokens.push(format!("when={when}"));
    }
    if let Some(source) = &field.count_from {
        tokens.push(format!("countfrom={source}"));
    }
    if field.optional {
        tokens.push("optional".to_string());
    }
    if field.pad_after != 0 {
        tokens.push(format!("pad={}", field.pad_after));
    }
    if let Some(fixed) = field.ty.fixed_length {
        if fixed != 0 {
            tokens.push(format!("fixed={fixed}"));
        }
    }
    if field.ty.format != IntFormat::Default {
        tokens.push(format!("format={}", field.ty.format.as_str()));
    }
    if let Some(prefix) = field.ty.length_prefix {
        tokens.push(format!("prefix={}", prefix.as_str()));
    }
    if let Some(enc) = field.ty.text_encoding {
        if enc != ScribeTextEncoding::Utf8 {
            tokens.push(format!("encoding={}", enc.as_str()));
        }
    }
    if field.ty.endian == Some(Endian::Big) {
        tokens.push("endian=big".to_string());
    }
    if let Some(name) = &field.ty.converter_name {
        tokens.push(format!("converter={name}"));
    }
    if let TypeKind::Union(u) = &field.ty.kind {
        tokens.push(format!("union={}", short_name(&u.name)));
    }
    if matches!(field.ty.kind, TypeKind::Array(_)) && field.ty.collection == CollectionKind::List {
        tokens.push("collection=list".to_string());
    }
    if matches!(field.ty.kind, TypeKind::Scalar(ScalarType::Char)) {
        tokens.push("kind=char".to_string());
    }
    tokens.join(",")
}

/// Go structs with `scribe` tags mirroring the wire layout
/// (mirrors `ScribeSchema.ToGoModel`).
pub fn to_go_model(target: &LayoutTarget) -> String {
    let ordered = collect_ordered(target);
    let enums = collect_enums(&ordered);
    let mut out = String::new();
    out.push_str("// Code generated by ScribeSchema.ToGoModel — StreamScribe structs with scribe tags mirroring the wire layout. DO NOT EDIT.\n");
    out.push_str("package schema\n\n");
    for entry in &ordered {
        match entry {
            LayoutTarget::Union(union) => {
                out.push_str(&format!(
                    "// {} is a union of: {}. On the wire it is discriminated by tag; there is no single Go struct (register the case structs with the streamscribe package's union registry).\n\n",
                    short_name(&union.name),
                    sorted_cases(union)
                        .iter()
                        .map(|(_t, m)| short_name(&m.name).to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            LayoutTarget::Model(model) => {
                out.push_str(&format!("type {} struct {{\n", short_name(&model.name)));
                for field in sort_fields(&model.fields) {
                    let mut ft = lang_type(Lang::Go, &field.ty);
                    if is_optional_field(&field) {
                        ft = format!("*{ft}");
                    }
                    out.push_str(&format!(
                        "\t{} {} `scribe:\"{}\"`\n",
                        field.name,
                        ft,
                        go_model_tag(&field)
                    ));
                }
                out.push_str("}\n\n");
            }
        }
    }
    for (name, def) in &enums {
        let en = short_name(name).to_string();
        out.push_str(&format!("type {} {}\n", en, lang_primitive(Lang::Go, def.underlying, None)));
        out.push_str("const (\n");
        for (n, v) in enum_pairs(def) {
            out.push_str(&format!("\t{}{} {} = {}\n", en, n, en, v));
        }
        out.push_str(")\n\n");
    }
    out
}
