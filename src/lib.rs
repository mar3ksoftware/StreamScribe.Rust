//! `#[derive(ScribeModel)]` for StreamScribe — the Rust language-level
//! model API. Annotate a struct's fields with `#[scribe(order = N, …)]`
//! and the derive emits a `streamscribe::ScribeModel` impl (schema,
//! row conversion, and the default `to_bytes`/`from_bytes` foldings).
//! Fieldless enums derive `scribe_enum_def()` / `to_scribe_value()` /
//! `from_scribe_value()` helpers used by struct fields of that type.
//!
//! ```ignore
//! #[derive(ScribeModel)]
//! #[scribe(name = "Player")]
//! pub struct Player {
//!     #[scribe(order = 0)]
//!     pub id: i32,
//!     #[scribe(order = 1)]
//!     pub name: String,
//!     #[scribe(order = 2)]
//!     pub scores: Vec<i32>,
//! }
//! ```

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::ext::IdentExt;
use syn::spanned::Spanned;
use syn::{
    Attribute, Data, DeriveInput, Expr, Field, Fields, GenericArgument, Ident, Lit,
    PathArguments, Token, Type,
};

/// Derives `streamscribe::ScribeModel` for a struct, or the enum
/// helper inherent impl for a fieldless enum.
#[proc_macro_derive(ScribeModel, attributes(scribe))]
pub fn scribe_model_derive(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as DeriveInput);
    match expand(&input) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

// ------------------------------------------------------------- attributes

#[derive(Default, Clone)]
struct ContainerAttrs {
    name: Option<String>,
    default_endian: Option<String>,
    default_length_prefix: Option<String>,
    underlying: Option<String>,
    transparent: bool,
}

#[derive(Default, Clone)]
struct FieldAttrs {
    order: Option<u32>,
    type_override: Option<String>,
    endian: Option<String>,
    format: Option<String>,
    prefix: Option<String>,
    encoding: Option<String>,
    fixed_length: Option<usize>,
    bit_offset: Option<u32>,
    bit_width: Option<u32>,
    when_s: Option<String>,
    count_from: Option<String>,
    optional: bool,
    pad_after: Option<usize>,
    converter: Option<String>,
    skip: bool,
    transparent: bool,
}

struct ScribeAttr {
    key: String,
    value: Option<Expr>,
    span: Span,
}

struct ScribeAttrList(Vec<ScribeAttr>);

impl syn::parse::Parse for ScribeAttrList {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let mut items = Vec::new();
        while !input.is_empty() {
            // `parse_any` accepts keywords such as `type`, which strict
            // `Ident`/`Meta` parsing rejects (`type = "enum"` is a
            // supported #[scribe(...)] option).
            let ident = input.call(Ident::parse_any)?;
            let span = ident.span();
            let value = if input.peek(Token![=]) {
                input.parse::<Token![=]>()?;
                Some(input.parse::<Expr>()?)
            } else {
                None
            };
            items.push(ScribeAttr {
                key: ident.to_string(),
                value,
                span,
            });
            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            } else {
                break;
            }
        }
        Ok(ScribeAttrList(items))
    }
}

fn parse_scribe_attrs(attrs: &[Attribute]) -> syn::Result<Vec<ScribeAttr>> {
    let mut out = Vec::new();
    for attr in attrs {
        if !attr.path().is_ident("scribe") {
            continue;
        }
        let list: ScribeAttrList = attr.parse_args()?;
        out.extend(list.0);
    }
    Ok(out)
}
fn lit_string(expr: &Expr, what: &str) -> syn::Result<String> {
    match expr {
        Expr::Lit(el) => match &el.lit {
            Lit::Str(s) => Ok(s.value()),
            _ => Err(syn::Error::new(
                expr.span(),
                format!("`{}` expects a string literal", what),
            )),
        },
        _ => Err(syn::Error::new(
            expr.span(),
            format!("`{}` expects a string literal", what),
        )),
    }
}

fn lit_u64(expr: &Expr, what: &str) -> syn::Result<u64> {
    match expr {
        Expr::Lit(el) => match &el.lit {
            Lit::Int(i) => i
                .base10_parse::<u64>()
                .map_err(|_| syn::Error::new(expr.span(), format!("`{}` expects an unsigned integer", what))),
            _ => Err(syn::Error::new(
                expr.span(),
                format!("`{}` expects an unsigned integer", what),
            )),
        },
        _ => Err(syn::Error::new(
            expr.span(),
            format!("`{}` expects an unsigned integer", what),
        )),
    }
}

fn lit_bool(expr: &Expr, what: &str) -> syn::Result<bool> {
    match expr {
        Expr::Lit(el) => match &el.lit {
            Lit::Bool(b) => Ok(b.value),
            _ => Err(syn::Error::new(
                expr.span(),
                format!("`{}` expects a boolean literal", what),
            )),
        },
        _ => Err(syn::Error::new(
            expr.span(),
            format!("`{}` expects a boolean literal", what),
        )),
    }
}

fn parse_container_attrs(input: &DeriveInput) -> syn::Result<ContainerAttrs> {
    let mut a = ContainerAttrs::default();
    for item in parse_scribe_attrs(&input.attrs)? {
        match (item.key.as_str(), item.value.as_ref()) {
            ("name", Some(e)) => a.name = Some(lit_string(e, "name")?),
            ("name", None) => return Err(flag_err(item.span, "name")),
            ("default_endian", Some(e)) => a.default_endian = Some(lit_string(e, "default_endian")?),
            ("default_endian", None) => return Err(flag_err(item.span, "default_endian")),
            ("default_length_prefix", Some(e)) => {
                a.default_length_prefix = Some(lit_string(e, "default_length_prefix")?)
            }
            ("default_length_prefix", None) => return Err(flag_err(item.span, "default_length_prefix")),
            ("underlying", Some(e)) => a.underlying = Some(lit_string(e, "underlying")?),
            ("underlying", None) => return Err(flag_err(item.span, "underlying")),
            ("transparent", None) => a.transparent = true,
            ("transparent", Some(e)) => a.transparent = lit_bool(e, "transparent")?,
            _ => {
                return Err(syn::Error::new(
                    item.span,
                    format!("unknown #[scribe(...)] container option `{}`", item.key),
                ))
            }
        }
    }
    Ok(a)
}

fn flag_err(span: Span, what: &str) -> syn::Error {
    syn::Error::new(
        span,
        format!("`{}` expects a value (`{} = ...`)", what, what),
    )
}

fn parse_field_attrs(field: &Field) -> syn::Result<FieldAttrs> {
    let mut a = FieldAttrs::default();
    for item in parse_scribe_attrs(&field.attrs)? {
        match (item.key.as_str(), item.value.as_ref()) {
            ("optional", None) => a.optional = true,
            ("optional", Some(e)) => a.optional = lit_bool(e, "optional")?,
            ("skip", None) => a.skip = true,
            ("skip", Some(e)) => a.skip = lit_bool(e, "skip")?,
            ("transparent", None) => a.transparent = true,
            ("transparent", Some(e)) => a.transparent = lit_bool(e, "transparent")?,
            ("order", Some(e)) => a.order = Some(lit_u64(e, "order")? as u32),
            ("order", None) => return Err(flag_err(item.span, "order")),
            ("type", Some(e)) => a.type_override = Some(lit_string(e, "type")?),
            ("type", None) => return Err(flag_err(item.span, "type")),
            ("endian", Some(e)) => a.endian = Some(lit_string(e, "endian")?),
            ("endian", None) => return Err(flag_err(item.span, "endian")),
            ("format", Some(e)) => a.format = Some(lit_string(e, "format")?),
            ("format", None) => return Err(flag_err(item.span, "format")),
            ("prefix", Some(e)) => a.prefix = Some(lit_string(e, "prefix")?),
            ("prefix", None) => return Err(flag_err(item.span, "prefix")),
            ("encoding", Some(e)) => a.encoding = Some(lit_string(e, "encoding")?),
            ("encoding", None) => return Err(flag_err(item.span, "encoding")),
            ("fixed_length", Some(e)) => a.fixed_length = Some(lit_u64(e, "fixed_length")? as usize),
            ("fixed_length", None) => return Err(flag_err(item.span, "fixed_length")),
            ("bit_offset", Some(e)) => a.bit_offset = Some(lit_u64(e, "bit_offset")? as u32),
            ("bit_offset", None) => return Err(flag_err(item.span, "bit_offset")),
            ("bit_width", Some(e)) => a.bit_width = Some(lit_u64(e, "bit_width")? as u32),
            ("bit_width", None) => return Err(flag_err(item.span, "bit_width")),
            ("when", Some(e)) => a.when_s = Some(lit_string(e, "when")?),
            ("when", None) => return Err(flag_err(item.span, "when")),
            ("count_from", Some(e)) => a.count_from = Some(lit_string(e, "count_from")?),
            ("count_from", None) => return Err(flag_err(item.span, "count_from")),
            ("pad_after", Some(e)) => a.pad_after = Some(lit_u64(e, "pad_after")? as usize),
            ("pad_after", None) => return Err(flag_err(item.span, "pad_after")),
            ("converter", Some(e)) => a.converter = Some(lit_string(e, "converter")?),
            ("converter", None) => return Err(flag_err(item.span, "converter")),
            _ => {
                return Err(syn::Error::new(
                    item.span,
                    format!("unknown #[scribe(...)] field option `{}`", item.key),
                ))
            }
        }
    }
    Ok(a)
}

// --------------------------------------------------------- option tokens

fn endian_token(s: &str, span: Span) -> syn::Result<TokenStream2> {
    match s {
        "little" | "LE" => Ok(quote!(::streamscribe::Endian::Little)),
        "big" | "BE" => Ok(quote!(::streamscribe::Endian::Big)),
        _ => Err(syn::Error::new(span, format!("unknown endian `{}` (expected \"little\" or \"big\")", s))),
    }
}

fn prefix_token(s: &str, span: Span) -> syn::Result<TokenStream2> {
    match s {
        "varUInt32" => Ok(quote!(::streamscribe::ScribeLengthPrefix::VarUInt32)),
        "u8" => Ok(quote!(::streamscribe::ScribeLengthPrefix::U8)),
        "u16" => Ok(quote!(::streamscribe::ScribeLengthPrefix::U16)),
        "u32" => Ok(quote!(::streamscribe::ScribeLengthPrefix::U32)),
        "none" => Ok(quote!(::streamscribe::ScribeLengthPrefix::None)),
        _ => Err(syn::Error::new(span, format!("unknown length prefix `{}`", s))),
    }
}

fn format_token(s: &str, span: Span) -> syn::Result<Option<TokenStream2>> {
    Ok(Some(match s {
        "default" => return Ok(None),
        "uint24" => quote!(::streamscribe::IntFormat::UInt24),
        "int24" => quote!(::streamscribe::IntFormat::Int24),
        "uint48" => quote!(::streamscribe::IntFormat::UInt48),
        "int48" => quote!(::streamscribe::IntFormat::Int48),
        "varUInt32" => quote!(::streamscribe::IntFormat::VarUInt32),
        "varInt32" => quote!(::streamscribe::IntFormat::VarInt32),
        "sevenBit" => quote!(::streamscribe::IntFormat::SevenBit),
        _ => return Err(syn::Error::new(span, format!("unknown format `{}`", s))),
    }))
}

fn encoding_token(s: &str, span: Span) -> syn::Result<TokenStream2> {
    match s {
        "utf8" => Ok(quote!(::streamscribe::ScribeTextEncoding::Utf8)),
        "ascii" => Ok(quote!(::streamscribe::ScribeTextEncoding::Ascii)),
        "latin1" => Ok(quote!(::streamscribe::ScribeTextEncoding::Latin1)),
        "utf16le" | "utf16" => Ok(quote!(::streamscribe::ScribeTextEncoding::Utf16Le)),
        "utf16be" => Ok(quote!(::streamscribe::ScribeTextEncoding::Utf16Be)),
        _ => Err(syn::Error::new(span, format!("unknown text encoding `{}`", s))),
    }
}

fn scalar_variant_token(name: &str) -> Option<TokenStream2> {
    Some(match name {
        "bool" => quote!(::streamscribe::ScalarType::Bool),
        "byte" => quote!(::streamscribe::ScalarType::Byte),
        "sbyte" => quote!(::streamscribe::ScalarType::SByte),
        "int16" => quote!(::streamscribe::ScalarType::Int16),
        "uint16" => quote!(::streamscribe::ScalarType::UInt16),
        "char" => quote!(::streamscribe::ScalarType::Char),
        "int32" => quote!(::streamscribe::ScalarType::Int32),
        "uint32" => quote!(::streamscribe::ScalarType::UInt32),
        "int64" => quote!(::streamscribe::ScalarType::Int64),
        "uint64" => quote!(::streamscribe::ScalarType::UInt64),
        "float16" => quote!(::streamscribe::ScalarType::Float16),
        "float32" => quote!(::streamscribe::ScalarType::Float32),
        "float64" => quote!(::streamscribe::ScalarType::Float64),
        "guid" => quote!(::streamscribe::ScalarType::Guid),
        "datetime" => quote!(::streamscribe::ScalarType::DateTime),
        "timespan" => quote!(::streamscribe::ScalarType::TimeSpan),
        "datetimeoffset" => quote!(::streamscribe::ScalarType::DateTimeOffset),
        "decimal" => quote!(::streamscribe::ScalarType::Decimal),
        _ => return None,
    })
}

// ------------------------------------------------------------- conversion

// Type payloads are boxed: syn::Type is large, and keeping Conv small
// avoids clippy::large_enum_variant (compile-time only; no runtime cost).
#[derive(Clone)]
enum Conv {
    Bool,
    Int,
    UInt,
    Char,
    Float32,
    Float64,
    Float16,
    Str,
    Bytes,
    Guid,
    Decimal,
    DateTimeOffset,
    DateTimeTicks,
    TimeSpanTicks,
    Model(Box<Type>),
    Enum(Box<Type>),
    Union(Box<Type>),
    Transparent(Box<Type>),
    CowStr,
    CowBytes,
    Array(Box<Conv>, Box<Type>),
    FixedArray(Box<Conv>, Box<Type>, Box<Type>, usize),
    Optional(Box<Conv>, Box<Type>),
    Custom(Box<Conv>),
}

fn conv_for_scalar_name(name: &str) -> Conv {
    match name {
        "bool" => Conv::Bool,
        "byte" | "uint16" | "uint32" | "uint64" => Conv::UInt,
        "sbyte" | "int16" | "int32" | "int64" => Conv::Int,
        "char" => Conv::Char,
        "float16" => Conv::Float16,
        "float32" => Conv::Float32,
        "float64" => Conv::Float64,
        "guid" => Conv::Guid,
        "datetime" => Conv::DateTimeTicks,
        "timespan" => Conv::TimeSpanTicks,
        "datetimeoffset" => Conv::DateTimeOffset,
        "decimal" => Conv::Decimal,
        _ => Conv::Int,
    }
}

/// Scalar-option builder suffixes (endian/format/encoding) layered at
/// leaf nodes; collection options (prefix/fixed) applied by callers.
fn scalar_suffix(fattrs: &FieldAttrs, span: Span, include_encoding: bool) -> syn::Result<TokenStream2> {
    let mut out = TokenStream2::new();
    if let Some(e) = &fattrs.endian {
        let t = endian_token(e, span)?;
        out.extend(quote!(.with_endian(#t)));
    }
    if let Some(f) = &fattrs.format {
        if let Some(t) = format_token(f, span)? {
            out.extend(quote!(.with_format(#t)));
        }
    }
    if include_encoding {
        if let Some(e) = &fattrs.encoding {
            let t = encoding_token(e, span)?;
            out.extend(quote!(.with_encoding(#t)));
        }
    }
    Ok(out)
}

fn last_segment(ty: &Type) -> Option<(String, Vec<GenericArgument>)> {
    if let Type::Path(tp) = ty {
        if tp.qself.is_some() {
            return None;
        }
        let seg = tp.path.segments.last()?;
        let args = match &seg.arguments {
            PathArguments::AngleBracketed(ab) => ab.args.iter().cloned().collect(),
            _ => Vec::new(),
        };
        return Some((seg.ident.to_string(), args));
    }
    None
}

fn generic_arg_type(args: &[GenericArgument], span: Span) -> syn::Result<Type> {
    match args.first() {
        Some(GenericArgument::Type(t)) => Ok(t.clone()),
        _ => Err(syn::Error::new(span, "expected a concrete generic type argument")),
    }
}

/// First type argument, skipping lifetime parameters (`Cow<'a, str>`).
fn first_type_arg(args: &[GenericArgument]) -> Option<Type> {
    args.iter().find_map(|a| match a {
        GenericArgument::Type(t) => Some(t.clone()),
        _ => None,
    })
}

fn lit_int_value(expr: &Expr) -> Option<i128> {
    match expr {
        Expr::Lit(el) => match &el.lit {
            Lit::Int(i) => parse_int_token(&i.to_string()),
            _ => None,
        },
        Expr::Unary(u) if matches!(u.op, syn::UnOp::Neg(_)) => lit_int_value(&u.expr).map(|v| -v),
        _ => None,
    }
}

fn parse_int_token(s: &str) -> Option<i128> {
    let cleaned: String = s.chars().filter(|c| *c != '_').collect();
    let (neg, digits) = match cleaned.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, cleaned.as_str()),
    };
    let mut digits = digits;
    for suf in ["i128", "u128", "isize", "usize", "i64", "u64", "i32", "u32", "i16", "u16", "i8", "u8"] {
        if let Some(stripped) = digits.strip_suffix(suf) {
            digits = stripped;
            break;
        }
    }
    let v = if let Some(hex) = digits.strip_prefix("0x") {
        i128::from_str_radix(hex, 16).ok()?
    } else if let Some(oct) = digits.strip_prefix("0o") {
        i128::from_str_radix(oct, 8).ok()?
    } else if let Some(bin) = digits.strip_prefix("0b") {
        i128::from_str_radix(bin, 2).ok()?
    } else {
        digits.parse::<i128>().ok()?
    };
    Some(if neg { -v } else { v })
}

fn classify(
    ty: &Type,
    override_: Option<&str>,
    fattrs: &FieldAttrs,
) -> syn::Result<(TokenStream2, Conv)> {
    let span = ty.span();
    if let Some(ov) = override_ {
        return match ov {
            "enum" => Ok((
                {
                    let sfx = scalar_suffix(fattrs, span, false)?;
                    quote!(::streamscribe::TypeOptions::enum_def(<#ty>::scribe_enum_def()) #sfx)
                },
                Conv::Enum(Box::new(ty.clone())),
            )),
            "array" => {
                let elem_ty = array_element_type(ty)?;
                let (eo, ec) = classify(&elem_ty, None, fattrs)?;
                Ok((
                    quote!(::streamscribe::TypeOptions::array(#eo)),
                    Conv::Array(Box::new(ec), Box::new(elem_ty)),
                ))
            }
            "string" => {
                let sfx = scalar_suffix(fattrs, span, true)?;
                Ok((quote!(::streamscribe::TypeOptions::string() #sfx), Conv::Str))
            }
            "bytes" => {
                let sfx = scalar_suffix(fattrs, span, false)?;
                Ok((quote!(::streamscribe::TypeOptions::bytes() #sfx), Conv::Bytes))
            }
            "model" => Ok((
                quote!(::streamscribe::TypeOptions::model(<#ty as ::streamscribe::ScribeModel>::model_def())),
                Conv::Model(Box::new(ty.clone())),
            )),
            "custom" => {
                let (o, c) = classify(ty, None, fattrs)?;
                Ok((o, Conv::Custom(Box::new(c))))
            }
            "union" => Ok((
                quote!(::streamscribe::TypeOptions::union(<#ty>::scribe_union_def())),
                Conv::Union(Box::new(ty.clone())),
            )),
            other => match scalar_variant_token(other) {
                Some(variant) => {
                    let sfx = scalar_suffix(fattrs, span, true)?;
                    Ok((
                        quote!(::streamscribe::TypeOptions::scalar(#variant) #sfx),
                        conv_for_scalar_name(other),
                    ))
                }
                None => Err(syn::Error::new(
                    span,
                    format!("unknown #[scribe(type = \"...\")] override `{}`", other),
                )),
            },
        };
    }

    if let Type::Array(arr) = ty {
        let n = lit_int_value(&arr.len)
            .and_then(|v| if v >= 0 && v <= usize::MAX as i128 { Some(v as usize) } else { None })
            .ok_or_else(|| syn::Error::new(arr.len.span(), "array length must be an unsigned integer literal"))?;
        let (eo, ec) = classify(&arr.elem, None, fattrs)?;
        return Ok((
            quote!(::streamscribe::TypeOptions::array(#eo).with_fixed_length(#n)),
            Conv::FixedArray(Box::new(ec), Box::new((*arr.elem).clone()), Box::new(ty.clone()), n),
        ));
    }
    if let Type::Slice(_) = ty {
        return Err(syn::Error::new(
            span,
            "slices are not supported as model fields (use Vec<T> or [T; N])",
        ));
    }
    if let Type::Reference(_) = ty {
        return Err(syn::Error::new(
            span,
            "borrowed reference fields cannot be built from an owned row (use Cow<'_, str> for strings)",
        ));
    }

    let (name, args) = match last_segment(ty) {
        Some(v) => v,
        None => {
            return Err(syn::Error::new(
                span,
                "unsupported field type (expected a named Rust type)",
            ))
        }
    };
    let scalar = |variant: TokenStream2, conv: Conv, encoding: bool| -> syn::Result<(TokenStream2, Conv)> {
        let sfx = scalar_suffix(fattrs, span, encoding)?;
        Ok((quote!(::streamscribe::TypeOptions::scalar(#variant) #sfx), conv))
    };
    match name.as_str() {
        "bool" if args.is_empty() => scalar(quote!(::streamscribe::ScalarType::Bool), Conv::Bool, false),
        "i8" if args.is_empty() => scalar(quote!(::streamscribe::ScalarType::SByte), Conv::Int, false),
        "u8" if args.is_empty() => scalar(quote!(::streamscribe::ScalarType::Byte), Conv::UInt, false),
        "i16" if args.is_empty() => scalar(quote!(::streamscribe::ScalarType::Int16), Conv::Int, false),
        "u16" if args.is_empty() => scalar(quote!(::streamscribe::ScalarType::UInt16), Conv::UInt, false),
        "i32" if args.is_empty() => scalar(quote!(::streamscribe::ScalarType::Int32), Conv::Int, false),
        "u32" if args.is_empty() => scalar(quote!(::streamscribe::ScalarType::UInt32), Conv::UInt, false),
        "i64" if args.is_empty() => scalar(quote!(::streamscribe::ScalarType::Int64), Conv::Int, false),
        "u64" if args.is_empty() => scalar(quote!(::streamscribe::ScalarType::UInt64), Conv::UInt, false),
        "f32" if args.is_empty() => scalar(quote!(::streamscribe::ScalarType::Float32), Conv::Float32, false),
        "f64" if args.is_empty() => scalar(quote!(::streamscribe::ScalarType::Float64), Conv::Float64, false),
        "char" if args.is_empty() => scalar(quote!(::streamscribe::ScalarType::Char), Conv::Char, false),
        "String" if args.is_empty() => {
            let sfx = scalar_suffix(fattrs, span, true)?;
            Ok((quote!(::streamscribe::TypeOptions::string() #sfx), Conv::Str))
        }
        "ScribeGuid" if args.is_empty() => scalar(quote!(::streamscribe::ScalarType::Guid), Conv::Guid, false),
        "ScribeDecimal" if args.is_empty() => scalar(quote!(::streamscribe::ScalarType::Decimal), Conv::Decimal, false),
        "ScribeDateTimeOffset" if args.is_empty() => {
            scalar(quote!(::streamscribe::ScalarType::DateTimeOffset), Conv::DateTimeOffset, false)
        }
        "Vec" if args.len() == 1 => {
            let elem_ty = generic_arg_type(&args, span)?;
            if let Some((en, ea)) = last_segment(&elem_ty) {
                if en == "u8" && ea.is_empty() {
                    let sfx = scalar_suffix(fattrs, span, false)?;
                    return Ok((quote!(::streamscribe::TypeOptions::bytes() #sfx), Conv::Bytes));
                }
            }
            let (eo, ec) = classify(&elem_ty, None, fattrs)?;
            Ok((
                quote!(::streamscribe::TypeOptions::array(#eo)),
                Conv::Array(Box::new(ec), Box::new(elem_ty)),
            ))
        }
        "Option" if args.len() == 1 => {
            let elem_ty = generic_arg_type(&args, span)?;
            let (eo, ec) = classify(&elem_ty, None, fattrs)?;
            Ok((eo, Conv::Optional(Box::new(ec), Box::new(elem_ty))))
        }
        "Box" if args.len() == 1 => {
            let elem_ty = generic_arg_type(&args, span)?;
            classify(&elem_ty, None, fattrs)
        }
        "Cow" if !args.is_empty() => {
            let inner = first_type_arg(&args)
                .ok_or_else(|| syn::Error::new(span, "Cow needs a type argument (Cow<'_, str> or Cow<'_, [u8]> is supported)"))?;
            if let Some((in_name, _)) = last_segment(&inner) {
                if in_name == "str" || in_name == "String" {
                    let sfx = scalar_suffix(fattrs, span, true)?;
                    return Ok((quote!(::streamscribe::TypeOptions::string() #sfx), Conv::CowStr));
                }
            }
            if let Type::Slice(sl) = &inner {
                if let Some((en, _)) = last_segment(&sl.elem) {
                    if en == "u8" {
                        let sfx = scalar_suffix(fattrs, span, false)?;
                        return Ok((quote!(::streamscribe::TypeOptions::bytes() #sfx), Conv::CowBytes));
                    }
                }
            }
            Err(syn::Error::new(
                span,
                "only Cow<'_, str> / Cow<'_, String> / Cow<'_, [u8]> fields are supported",
            ))
        }
        _ if args.is_empty() => Ok((
            quote!(::streamscribe::TypeOptions::model(<#ty as ::streamscribe::ScribeModel>::model_def())),
            Conv::Model(Box::new(ty.clone())),
        )),
        _ => Err(syn::Error::new(
            span,
            format!(
                "unsupported field type `{}` for ScribeModel derive (generic/container types other than Vec/Option/Box need a #[scribe(type = ...)] override)",
                name
            ),
        )),
    }
}

fn array_element_type(ty: &Type) -> syn::Result<Type> {
    if let Type::Array(arr) = ty {
        return Ok((*arr.elem).clone());
    }
    if let Some((name, args)) = last_segment(ty) {
        if name == "Vec" && args.len() == 1 {
            return generic_arg_type(&args, ty.span());
        }
    }
    Err(syn::Error::new(
        ty.span(),
        "type = \"array\" needs a Vec<T> or [T; N] field type",
    ))
}

/// `var` evaluates to `&FieldType`.
fn to_expr(conv: &Conv, var: &TokenStream2) -> TokenStream2 {
    match conv {
        Conv::Bool => quote!(::streamscribe::Value::Bool(*#var)),
        Conv::Int => quote!(::streamscribe::Value::Int(*#var as i64)),
        Conv::UInt => quote!(::streamscribe::Value::UInt(*#var as u64)),
        Conv::Char => quote!(::streamscribe::Value::Int(*#var as i64)),
        Conv::Float32 => quote!(::streamscribe::Value::Float(*#var as f64)),
        Conv::Float64 => quote!(::streamscribe::Value::Float(*#var)),
        Conv::Float16 => quote!(::streamscribe::Value::Float16(*#var)),
        Conv::Str => quote!(::streamscribe::Value::Str((*#var).clone())),
        Conv::Bytes => quote!(::streamscribe::Value::Bytes((*#var).clone())),
        Conv::Guid => quote!(::streamscribe::Value::Guid(*#var)),
        Conv::Decimal => quote!(::streamscribe::Value::Decimal(*#var)),
        Conv::DateTimeOffset => quote!(::streamscribe::Value::DateTimeOffset(*#var)),
        Conv::DateTimeTicks => quote!(::streamscribe::Value::DateTimeTicks(*#var)),
        Conv::TimeSpanTicks => quote!(::streamscribe::Value::TimeSpanTicks(*#var)),
        Conv::Model(ty) => {
            quote!(::streamscribe::Value::Model(<#ty as ::streamscribe::ScribeModel>::to_row(#var)))
        }
        Conv::Enum(ty) => quote!(<#ty>::to_scribe_value(#var)),
        Conv::Union(ty) => quote!(<#ty>::to_scribe_union_value(#var)),
        Conv::Transparent(ty) => {
            quote!(<#ty as ::streamscribe::ScribeTransparent>::scribe_to_value(#var))
        }
        Conv::CowStr => quote!(::streamscribe::Value::Str((*#var).clone().into_owned())),
        Conv::CowBytes => quote!(::streamscribe::Value::Bytes((*#var).clone().into_owned())),
        Conv::Array(elem, _) | Conv::FixedArray(elem, _, _, _) => {
            let inner = to_expr(elem, &quote!(__e));
            quote!(::streamscribe::Value::List((#var).iter().map(|__e| #inner).collect()))
        }
        Conv::Optional(inner, _) => {
            let inner_expr = to_expr(inner, &quote!(__x));
            quote!(match #var {
                Some(__x) => #inner_expr,
                None => ::streamscribe::Value::Null,
            })
        }
        Conv::Custom(inner) => to_expr(inner, var),
    }
}

fn err_expected(field_name: &str, expected: &str, vv: &Ident) -> TokenStream2 {
    let expected_lit = syn::LitStr::new(expected, Span::call_site());
    let name_lit = syn::LitStr::new(field_name, Span::call_site());
    quote!(::streamscribe::ScribeError::format(format!(
        "field '{}': expected {} value, got {:?}",
        #name_lit, #expected_lit, #vv
    )))
}

/// `vv` is bound to `&Value`; result is `Result<TargetTy>`.
fn from_expr(conv: &Conv, ty: &Type, vv: &Ident, field_name: &str) -> TokenStream2 {
    let err = |expected: &str| err_expected(field_name, expected, vv);
    let e_bool = err("bool");
    let e_int = err("int");
    let e_uint = err("uint");
    let e_float = err("float");
    let e_float16 = err("float16");
    let e_string = err("string");
    let e_bytes = err("bytes");
    let e_guid = err("guid");
    let e_decimal = err("decimal");
    let e_datetimeoffset = err("datetimeoffset");
    let e_datetime_ticks = err("datetime ticks");
    let e_timespan_ticks = err("timespan ticks");
    let e_model = err("model");
    let e_list = err("list");
    match conv {
        Conv::Bool => quote!(match #vv {
            ::streamscribe::Value::Bool(__x) => Ok(*__x),
            _ => Err(#e_bool)
        }),
        Conv::Int => quote!(match #vv {
            ::streamscribe::Value::Int(__x) => Ok(*__x as #ty),
            ::streamscribe::Value::UInt(__x) => Ok(*__x as #ty),
            _ => Err(#e_int)
        }),
        Conv::UInt => quote!(match #vv {
            ::streamscribe::Value::UInt(__x) => Ok(*__x as #ty),
            ::streamscribe::Value::Int(__x) => Ok(*__x as #ty),
            _ => Err(#e_uint)
        }),
        Conv::Char => {
            let e = err("char");
            quote!(match #vv {
                ::streamscribe::Value::Int(__x) => match char::from_u32(*__x as u32) {
                    Some(__c) => Ok(__c as #ty),
                    None => Err(#e),
                },
                ::streamscribe::Value::UInt(__x) => match char::from_u32(*__x as u32) {
                    Some(__c) => Ok(__c as #ty),
                    None => Err(#e),
                },
                _ => Err(#e)
            })
        }
        Conv::Float32 | Conv::Float64 => quote!(match #vv {
            ::streamscribe::Value::Float(__x) => Ok(*__x as #ty),
            _ => Err(#e_float)
        }),
        Conv::Float16 => quote!(match #vv {
            ::streamscribe::Value::Float16(__x) => Ok(*__x as #ty),
            ::streamscribe::Value::Float(__x) => Ok(::streamscribe::float16::f64_to_f16_bits(*__x) as #ty),
            _ => Err(#e_float16)
        }),
        Conv::Str => quote!(match #vv {
            ::streamscribe::Value::Str(__x) => Ok(__x.clone()),
            _ => Err(#e_string)
        }),
        Conv::Bytes => quote!(match #vv {
            ::streamscribe::Value::Bytes(__x) => Ok(__x.clone()),
            ::streamscribe::Value::List(__items) => {
                let mut __out = ::std::vec::Vec::with_capacity(__items.len());
                for __i in __items {
                    match __i {
                        ::streamscribe::Value::Int(__n) => __out.push(*__n as u8),
                        ::streamscribe::Value::UInt(__n) => __out.push(*__n as u8),
                        _ => return Err(#e_bytes),
                    }
                }
                Ok(__out)
            }
            _ => Err(#e_bytes)
        }),
        Conv::CowStr => quote!(match #vv {
            ::streamscribe::Value::Str(__x) => Ok(::std::borrow::Cow::Owned(__x.clone())),
            _ => Err(#e_string)
        }),
        Conv::CowBytes => quote!(match #vv {
            ::streamscribe::Value::Bytes(__x) => Ok(::std::borrow::Cow::Owned(__x.clone())),
            ::streamscribe::Value::List(__items) => {
                let mut __out = ::std::vec::Vec::with_capacity(__items.len());
                for __i in __items {
                    match __i {
                        ::streamscribe::Value::Int(__n) => __out.push(*__n as u8),
                        ::streamscribe::Value::UInt(__n) => __out.push(*__n as u8),
                        _ => return Err(#e_bytes),
                    }
                }
                Ok(::std::borrow::Cow::Owned(__out))
            }
            _ => Err(#e_bytes)
        }),
        Conv::Guid => quote!(match #vv {
            ::streamscribe::Value::Guid(__x) => Ok(*__x),
            ::streamscribe::Value::Str(__x) => match <#ty>::parse(__x) {
                Ok(__g) => Ok(__g),
                Err(_) => Err(#e_guid),
            },
            _ => Err(#e_guid)
        }),
        Conv::Decimal => quote!(match #vv {
            ::streamscribe::Value::Decimal(__x) => Ok(*__x),
            ::streamscribe::Value::Str(__x) => match <#ty>::parse(__x) {
                Ok(__d) => Ok(__d),
                Err(_) => Err(#e_decimal),
            },
            _ => Err(#e_decimal)
        }),
        Conv::DateTimeOffset => quote!(match #vv {
            ::streamscribe::Value::DateTimeOffset(__x) => Ok(*__x),
            _ => Err(#e_datetimeoffset)
        }),
        Conv::DateTimeTicks => quote!(match #vv {
            ::streamscribe::Value::DateTimeTicks(__x) => Ok(*__x as #ty),
            ::streamscribe::Value::Int(__x) => Ok(*__x as #ty),
            ::streamscribe::Value::UInt(__x) => Ok(*__x as #ty),
            _ => Err(#e_datetime_ticks)
        }),
        Conv::TimeSpanTicks => quote!(match #vv {
            ::streamscribe::Value::TimeSpanTicks(__x) => Ok(*__x as #ty),
            ::streamscribe::Value::Int(__x) => Ok(*__x as #ty),
            ::streamscribe::Value::UInt(__x) => Ok(*__x as #ty),
            _ => Err(#e_timespan_ticks)
        }),
        Conv::Model(model_ty) => quote!(match #vv {
            ::streamscribe::Value::Model(__r) => <#model_ty as ::streamscribe::ScribeModel>::from_row(__r),
            _ => Err(#e_model)
        }),
        Conv::Enum(enum_ty) => quote!(<#enum_ty>::from_scribe_value(#vv)),
        Conv::Union(union_ty) => quote!(<#union_ty>::from_scribe_union_value(#vv)),
        Conv::Transparent(trans_ty) => {
            quote!(<#trans_ty as ::streamscribe::ScribeTransparent>::scribe_from_value(#vv))
        }
        Conv::Array(elem, elem_ty) => {
            let inner = from_expr(elem, elem_ty, &format_ident!("__e"), field_name);
            quote!(match #vv {
                ::streamscribe::Value::List(__items) => {
                    __items.iter().map(|__e| #inner).collect()
                }
                _ => Err(#e_list)
            })
        }
        Conv::FixedArray(elem, elem_ty, arr_ty, _n) => {
            let inner = from_expr(elem, elem_ty, &format_ident!("__e"), field_name);
            let len_err = {
                let name_lit = syn::LitStr::new(field_name, Span::call_site());
                quote!(::streamscribe::ScribeError::format(format!(
                    "field '{}': array length mismatch", #name_lit
                )))
            };
            quote!(match #vv {
                ::streamscribe::Value::List(__items) => {
                    match __items.iter().map(|__e| #inner).collect::<::streamscribe::Result<::std::vec::Vec<#elem_ty>>>() {
                        Ok(__col) => match <#arr_ty>::try_from(__col) {
                            Ok(__a) => Ok(__a),
                            Err(_) => Err(#len_err),
                        },
                        Err(__e) => Err(__e),
                    }
                }
                _ => Err(#e_list)
            })
        }
        Conv::Optional(elem, elem_ty) => {
            let other = format_ident!("__other");
            let inner = from_expr(elem, elem_ty, &other, field_name);
            quote!(match #vv {
                ::streamscribe::Value::Null => Ok(None),
                __other => match #inner {
                    Ok(__x) => Ok(Some(__x)),
                    Err(__e) => Err(__e),
                }
            })
        }
        Conv::Custom(inner) => from_expr(inner, ty, vv, field_name),
    }
}

// ------------------------------------------------------------------ expand

fn expand(input: &DeriveInput) -> syn::Result<TokenStream2> {
    match &input.data {
        Data::Struct(data) => expand_struct(input, data),
        Data::Enum(data) => expand_enum(input, data),
        Data::Union(u) => Err(syn::Error::new(
            u.union_token.span,
            "ScribeModel derive does not support unions (the union keyword); model the cases as separate structs",
        )),
    }
}

fn expand_struct(input: &DeriveInput, data: &syn::DataStruct) -> syn::Result<TokenStream2> {
    let ident = &input.ident;
    let container = parse_container_attrs(input)?;
    if container.transparent {
        return expand_transparent(input, data, &container);
    }
    let model_name = container
        .name
        .clone()
        .unwrap_or_else(|| ident.to_string());
    let fields = match &data.fields {
        Fields::Named(named) => &named.named,
        _ => {
            return Err(syn::Error::new(
                ident.span(),
                "ScribeModel derive only supports structs with named fields (tuple structs need #[scribe(transparent)])",
            ))
        }
    };

    let mut field_defs: Vec<TokenStream2> = Vec::new();
    let mut row_entries: Vec<TokenStream2> = Vec::new();
    let mut init_entries: Vec<TokenStream2> = Vec::new();

    for field in fields.iter() {
        let fname = field.ident.clone().expect("named fields");
        let fname_str = fname.to_string();
        let name_lit = syn::LitStr::new(&fname_str, fname.span());
        let fattrs = parse_field_attrs(field)?;
        if fattrs.skip {
            init_entries.push(quote!(#fname: ::std::default::Default::default()));
            continue;
        }
        let order = match fattrs.order {
            Some(o) => o,
            None => {
                return Err(syn::Error::new(
                    fname.span(),
                    format!(
                        "field `{}` is missing `order` in #[scribe(...)] (or use #[scribe(skip)])",
                        fname_str
                    ),
                ))
            }
        };
        let fty = &field.ty;
        let (mut opts, conv) = if fattrs.transparent {
            (
                quote!(<#fty as ::streamscribe::ScribeTransparent>::scribe_type_options()),
                Conv::Transparent(Box::new(field.ty.clone())),
            )
        } else {
            classify(&field.ty, fattrs.type_override.as_deref(), &fattrs)?
        };
        let is_optional =
            fattrs.optional || matches!(conv, Conv::Optional(_, _)) || matches!(&conv, Conv::Custom(inner) if matches!(**inner, Conv::Optional(_, _)));
        if matches!(conv, Conv::Custom(_)) && fattrs.converter.is_none() {
            return Err(syn::Error::new(
                fname.span(),
                format!(
                    "field `{}` uses type = \"custom\" but has no converter = \"name\"",
                    fname_str
                ),
            ));
        }
        if let Some(c) = &fattrs.converter {
            let c_lit = syn::LitStr::new(c, fname.span());
            opts = quote!(#opts.with_converter_name(#c_lit));
        }
        if let Some(p) = &fattrs.prefix {
            let t = prefix_token(p, fname.span())?;
            opts = quote!(#opts.with_prefix(#t));
        }
        if let Some(n) = fattrs.fixed_length {
            opts = quote!(#opts.with_fixed_length(#n));
        }

        let ty = &field.ty;
        field_defs.push({
            let mut def = quote!(::streamscribe::FieldDef::new(#name_lit, #order, #opts));
            if let (Some(o), Some(w)) = (fattrs.bit_offset, fattrs.bit_width) {
                def.extend(quote!(.with_bits(#o, #w)));
            } else if let Some(w) = fattrs.bit_width {
                def.extend(quote!(.with_bits(0u32, #w)));
            }
            if let Some(s) = &fattrs.when_s {
                let lit = syn::LitStr::new(s, fname.span());
                def.extend(quote!(.with_when(#lit)));
            }
            if let Some(s) = &fattrs.count_from {
                let lit = syn::LitStr::new(s, fname.span());
                def.extend(quote!(.with_count_from(#lit)));
            }
            if is_optional {
                def.extend(quote!(.with_optional(true)));
            }
            if let Some(n) = fattrs.pad_after {
                def.extend(quote!(.with_pad_after(#n)));
            }
            def
        });

        let access = quote!(&self.#fname);
        let to_e = to_expr(&conv, &access);
        row_entries.push(quote!((#name_lit.to_string(), #to_e)));

        let vv = format_ident!("__v");
        let from_e = from_expr(&conv, ty, &vv, &fname_str);
        if is_optional {
            init_entries.push(quote!(#fname: match ::streamscribe::row_get(row, #name_lit) {
                Some(__v) => (#from_e)?,
                None => ::std::default::Default::default(),
            }));
        } else {
            let model_lit = syn::LitStr::new(&model_name, ident.span());
            init_entries.push(quote!(#fname: match ::streamscribe::row_get(row, #name_lit) {
                Some(__v) => (#from_e)?,
                None => return Err(::streamscribe::ScribeError::format(format!(
                    "missing field '{}' in row for model '{}'", #name_lit, #model_lit
                ))),
            }));
        }
    }

    let mut def_setters = TokenStream2::new();
    if let Some(e) = &container.default_endian {
        let t = endian_token(e, ident.span())?;
        def_setters.extend(quote!(let __def = { let mut d = __def; d.default_endian = Some(#t); d };));
    }
    if let Some(p) = &container.default_length_prefix {
        let t = prefix_token(p, ident.span())?;
        def_setters.extend(
            quote!(let __def = { let mut d = __def; d.default_length_prefix = Some(#t); d };),
        );
    }
    let name_lit = syn::LitStr::new(&model_name, ident.span());

    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    Ok(quote! {
        impl #impl_generics ::streamscribe::ScribeModel for #ident #ty_generics #where_clause {
            fn model_def() -> ::std::sync::Arc<::streamscribe::ModelDef> {
                static __SCRIBE_DEF: ::std::sync::OnceLock<
                    ::std::sync::Arc<::streamscribe::ModelDef>,
                > = ::std::sync::OnceLock::new();
                __SCRIBE_DEF
                    .get_or_init(|| {
                        #[allow(clippy::redundant_closure_call)]
                        let __def = ::streamscribe::ModelDef::new(
                            #name_lit,
                            ::std::vec![#(#field_defs),*],
                        );
                        #def_setters
                        ::std::sync::Arc::new(
                            ::streamscribe::model::define_model(__def)
                                .expect("ScribeModel derive: invalid model definition"),
                        )
                    })
                    .clone()
            }

            fn to_row(&self) -> ::streamscribe::Row {
                ::std::vec![#(#row_entries),*]
            }

            fn from_row(row: &::streamscribe::Row) -> ::streamscribe::Result<Self> {
                Ok(Self { #(#init_entries),* })
            }
        }
    })
}

fn underlying_info(name: &str, span: Span) -> syn::Result<(TokenStream2, bool)> {
    Ok(match name {
        "sbyte" => (quote!(::streamscribe::ScalarType::SByte), true),
        "byte" => (quote!(::streamscribe::ScalarType::Byte), false),
        "int16" => (quote!(::streamscribe::ScalarType::Int16), true),
        "uint16" => (quote!(::streamscribe::ScalarType::UInt16), false),
        "int32" => (quote!(::streamscribe::ScalarType::Int32), true),
        "uint32" => (quote!(::streamscribe::ScalarType::UInt32), false),
        "int64" => (quote!(::streamscribe::ScalarType::Int64), true),
        "uint64" => (quote!(::streamscribe::ScalarType::UInt64), false),
        _ => {
            return Err(syn::Error::new(
                span,
                format!("unsupported enum underlying type `{}` (integral scalars only)", name),
            ))
        }
    })
}

fn expand_enum(input: &DeriveInput, data: &syn::DataEnum) -> syn::Result<TokenStream2> {
    let ident = &input.ident;
    let container = parse_container_attrs(input)?;
    let has_payload = data
        .variants
        .iter()
        .any(|v| !matches!(v.fields, Fields::Unit));
    if has_payload {
        return expand_enum_union(input, data, &container);
    }
    let enum_name = container
        .name
        .clone()
        .unwrap_or_else(|| ident.to_string());
    let underlying_name = container.underlying.clone().unwrap_or_else(|| "int32".to_string());
    let (scalar_tok, signed) = underlying_info(&underlying_name, ident.span())?;

    let mut def_inserts: Vec<TokenStream2> = Vec::new();
    let mut to_arms: Vec<TokenStream2> = Vec::new();
    let mut from_arms: Vec<TokenStream2> = Vec::new();
    let mut prev: i128 = -1;
    let mut seen_values: Vec<i128> = Vec::new();
    for variant in data.variants.iter() {
        if !matches!(variant.fields, Fields::Unit) {
            return Err(syn::Error::new(
                variant.ident.span(),
                "ScribeModel derive for enums only supports fieldless variants",
            ));
        }
        let value: i128 = match &variant.discriminant {
            Some((_, expr)) => lit_int_value(expr).ok_or_else(|| {
                syn::Error::new(variant.ident.span(), "enum discriminant must be an integer literal")
            })?,
            None => prev + 1,
        };
        if seen_values.contains(&value) {
            return Err(syn::Error::new(
                variant.ident.span(),
                format!("duplicate enum discriminant value {}", value),
            ));
        }
        seen_values.push(value);
        prev = value;
        let vname = variant.ident.to_string();
        let vname_lit = syn::LitStr::new(&vname, variant.ident.span());
        def_inserts.push(quote!(__def.values.insert(#vname_lit.to_string(), #value);));
        let vid = &variant.ident;
        if signed {
            let lit = value as i64;
            to_arms.push(quote!(Self::#vid => ::streamscribe::Value::Int(#lit)));
            from_arms.push(quote!(#lit => Ok(Self::#vid)));
        } else {
            if value < 0 {
                return Err(syn::Error::new(
                    variant.ident.span(),
                    "negative discriminant for unsigned enum underlying type",
                ));
            }
            let lit = value as u64;
            to_arms.push(quote!(Self::#vid => ::streamscribe::Value::UInt(#lit)));
            from_arms.push(quote!(#lit => Ok(Self::#vid)));
        }
    }
    let name_lit = syn::LitStr::new(&enum_name, ident.span());
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let value_ctor = if signed {
        quote!(::streamscribe::Value::Int(__x))
    } else {
        quote!(::streamscribe::Value::UInt(__x))
    };
    Ok(quote! {
        impl #impl_generics #ident #ty_generics #where_clause {
            /// The enum definition used by derived model fields of this type.
            pub fn scribe_enum_def() -> ::std::sync::Arc<::streamscribe::EnumDef> {
                static __SCRIBE_ENUM_DEF: ::std::sync::OnceLock<
                    ::std::sync::Arc<::streamscribe::EnumDef>,
                > = ::std::sync::OnceLock::new();
                __SCRIBE_ENUM_DEF
                    .get_or_init(|| {
                        let mut __def = ::streamscribe::EnumDef::new(#name_lit, #scalar_tok);
                        #(#def_inserts)*
                        ::std::sync::Arc::new(__def)
                    })
                    .clone()
            }

            /// The wire value of this enum constant.
            pub fn to_scribe_value(&self) -> ::streamscribe::Value {
                match self { #(#to_arms),* }
            }

            /// Builds a constant from its wire value.
            pub fn from_scribe_value(__v: &::streamscribe::Value) -> ::streamscribe::Result<Self> {
                match __v {
                    #value_ctor => match *__x {
                        #(#from_arms),*,
                        __u => Err(::streamscribe::ScribeError::format(format!(
                            "unknown value {:?} for enum '{}'", __u, #name_lit
                        ))),
                    },
                    _ => Err(::streamscribe::ScribeError::format(format!(
                        "expected integral value for enum '{}'", #name_lit
                    ))),
                }
            }
        }
    })
}

// ------------------------------------------------------- transparent newtypes

fn expand_transparent(
    input: &DeriveInput,
    data: &syn::DataStruct,
    _container: &ContainerAttrs,
) -> syn::Result<TokenStream2> {
    let ident = &input.ident;
    let inner_field = match &data.fields {
        Fields::Unnamed(u) if u.unnamed.len() == 1 => &u.unnamed[0],
        _ => {
            return Err(syn::Error::new(
                ident.span(),
                "#[scribe(transparent)] needs a tuple struct with exactly one field, e.g. struct UserId(u32)",
            ))
        }
    };
    let empty_attrs = FieldAttrs::default();
    let (opts, conv) = classify(&inner_field.ty, None, &empty_attrs)?;
    let inner_ty = &inner_field.ty;
    let to_e = to_expr(&conv, &quote!(&self.0));
    let vv = format_ident!("__v");
    let from_e = from_expr(&conv, inner_ty, &vv, &ident.to_string());
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    Ok(quote! {
        impl #impl_generics ::streamscribe::ScribeTransparent for #ident #ty_generics #where_clause {
            fn scribe_type_options() -> ::streamscribe::TypeOptions {
                #opts
            }

            fn scribe_to_value(&self) -> ::streamscribe::Value {
                #to_e
            }

            fn scribe_from_value(__v: &::streamscribe::Value) -> ::streamscribe::Result<Self> {
                Ok(Self((#from_e)?))
            }
        }
    })
}

// ------------------------------------------------------------- union enums

fn variant_tag(variant: &syn::Variant) -> syn::Result<Option<u64>> {
    for item in parse_scribe_attrs(&variant.attrs)? {
        if item.key == "tag" {
            match item.value.as_ref() {
                Some(e) => return Ok(Some(lit_u64(e, "tag")?)),
                None => return Err(flag_err(item.span, "tag")),
            }
        }
    }
    Ok(None)
}

fn expand_enum_union(
    input: &DeriveInput,
    data: &syn::DataEnum,
    container: &ContainerAttrs,
) -> syn::Result<TokenStream2> {
    let ident = &input.ident;
    let union_name = container
        .name
        .clone()
        .unwrap_or_else(|| ident.to_string());
    let name_lit = syn::LitStr::new(&union_name, ident.span());

    let mut def_cases: Vec<TokenStream2> = Vec::new();
    let mut to_arms: Vec<TokenStream2> = Vec::new();
    let mut from_arms: Vec<TokenStream2> = Vec::new();
    let mut prev: i128 = -1;
    let mut seen_tags: Vec<u32> = Vec::new();
    for variant in data.variants.iter() {
        let inner_ty = match &variant.fields {
            Fields::Unnamed(u) if u.unnamed.len() == 1 => &u.unnamed[0].ty,
            _ => {
                return Err(syn::Error::new(
                    variant.ident.span(),
                    "union variants must be tuple variants holding one case struct, e.g. Circle(Circle)",
                ))
            }
        };
        let tag_attr = variant_tag(variant)?;
        let discriminant = variant
            .discriminant
            .as_ref()
            .and_then(|(_, e)| lit_int_value(e));
        let value: i128 = match (tag_attr, discriminant) {
            (Some(t), _) => t as i128,
            (None, Some(d)) => d,
            (None, None) => prev + 1,
        };
        prev = value;
        if !(0..=i64::from(u32::MAX) as i128).contains(&value) {
            return Err(syn::Error::new(
                variant.ident.span(),
                "union tag out of range (0..=u32::MAX)",
            ));
        }
        let tag = value as u32;
        if seen_tags.contains(&tag) {
            return Err(syn::Error::new(
                variant.ident.span(),
                format!("duplicate union tag {}", tag),
            ));
        }
        seen_tags.push(tag);
        let vid = &variant.ident;
        def_cases.push(quote!((#tag, <#inner_ty as ::streamscribe::ScribeModel>::model_def())));
        to_arms.push(quote!(
            Self::#vid(__c) => ::streamscribe::Value::Union {
                tag: #tag,
                value: ::std::boxed::Box::new(<#inner_ty as ::streamscribe::ScribeModel>::to_row(__c)),
            }
        ));
        from_arms.push(quote!(
            #tag => Ok(Self::#vid(<#inner_ty as ::streamscribe::ScribeModel>::from_row(__r)?))
        ));
    }

    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    Ok(quote! {
        impl #impl_generics #ident #ty_generics #where_clause {
            /// The union definition used by derived model fields of this type
            /// (via `#[scribe(type = "union")]`).
            pub fn scribe_union_def() -> ::std::sync::Arc<::streamscribe::UnionDef> {
                static __SCRIBE_UNION_DEF: ::std::sync::OnceLock<
                    ::std::sync::Arc<::streamscribe::UnionDef>,
                > = ::std::sync::OnceLock::new();
                __SCRIBE_UNION_DEF
                    .get_or_init(|| {
                        ::std::sync::Arc::new(::streamscribe::UnionDef::new(
                            #name_lit,
                            ::std::vec![#(#def_cases),*],
                        ))
                    })
                    .clone()
            }

            /// The wire value of this union member.
            pub fn to_scribe_union_value(&self) -> ::streamscribe::Value {
                match self { #(#to_arms),* }
            }

            /// Builds a member from its wire value.
            pub fn from_scribe_union_value(__v: &::streamscribe::Value) -> ::streamscribe::Result<Self> {
                match __v {
                    ::streamscribe::Value::Union { tag: __t, value: __r } => match *__t {
                        #(#from_arms),*,
                        __u => Err(::streamscribe::ScribeError::format(format!(
                            "unknown tag {:?} for union '{}'", __u, #name_lit
                        ))),
                    },
                    _ => Err(::streamscribe::ScribeError::format(format!(
                        "expected union value for '{}'", #name_lit
                    ))),
                }
            }
        }
    })
}
