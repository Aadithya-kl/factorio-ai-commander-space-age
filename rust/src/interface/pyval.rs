//! 工具参数校验器（宽松模式）：按 assets/tool_models.json 目录校验工具参数。
//!
//! 覆盖：未知键（extra=forbid）、必填、类型宽松转换（int/float/str/bool/list/dict/tuple/literal/union/嵌套模型）、
//! Field 约束（gt/ge/lt/le/min_length/max_length）、str 去首尾空白、默认值/默认工厂，
//! 以及手写的字段与模型校验器（按 (模型, 字段) 放在 custom_* 里）。
//! ValueError 包装成 "Value error, ..."；CommandError 直接透传。

use crate::core::utils::{py_float_str, py_num_str, py_repr, py_str_repr, Json, Map};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum TypeDesc {
    Any,
    None,
    Bool,
    Int,
    Float,
    Str,
    Literal { values: Vec<Json> },
    Union { of: Vec<TypeDesc> },
    List { item: Box<TypeDesc> },
    Tuple { items: Vec<TypeDesc> },
    Dict { key: Box<TypeDesc>, value: Box<TypeDesc> },
    Model { name: String },
    Unknown { repr: String },
}

#[derive(Debug, Clone, Deserialize)]
pub struct FieldDesc {
    pub name: String,
    pub required: bool,
    pub default: Json,
    pub has_factory: bool,
    pub factory: Json,
    #[serde(rename = "type")]
    pub ty: TypeDesc,
    #[serde(default)]
    pub constraints: Map,
    #[serde(default)]
    pub alias: Option<String>,
    pub numeric: bool,
    pub allows_bool: bool,
    pub list_numeric_only: bool,
    pub dict_numeric_only: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VariantDesc {
    pub tool_name: String,
    pub payload_field: String,
    pub discriminator: Option<String>,
    pub payload_discriminator: Option<String>,
    pub default_variant: Option<String>,
    pub variants: indexmap::IndexMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModelDesc {
    pub fields: Vec<FieldDesc>,
    pub extra: Option<String>,
    pub strip: bool,
    pub allow_inf_nan: bool,
    pub strict_base: bool,
    #[serde(default)]
    pub required_hints: Vec<String>,
    #[serde(default)]
    pub variant: Option<VariantDesc>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ToolDesc {
    pub name: String,
    pub model: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Catalog {
    pub tools: Vec<ToolDesc>,
    pub models: HashMap<String, ModelDesc>,
}

pub fn catalog() -> &'static Catalog {
    static C: OnceLock<Catalog> = OnceLock::new();
    C.get_or_init(|| serde_json::from_str(include_str!("../../assets/tool_models.json")).expect("tool_models.json"))
}

/// 一条校验错误。
#[derive(Debug, Clone)]
pub struct ValErr {
    pub loc: Vec<Json>,
    pub msg: String,
    pub typ: String,
    pub input: Json,
}

/// 校验失败：ValidationError（可汇总的字段错误）或 CommandError（自定义校验器直接抛出，原样透传）。
#[derive(Debug, Clone)]
pub enum Fail {
    Invalid(Vec<ValErr>),
    Command(String),
}

fn err(loc: &[Json], typ: &str, msg: impl Into<String>, input: &Json) -> ValErr {
    ValErr { loc: loc.to_vec(), msg: msg.into(), typ: typ.into(), input: input.clone() }
}

fn with(loc: &[Json], p: Json) -> Vec<Json> {
    let mut v = loc.to_vec();
    v.push(p);
    v
}

fn num_text(v: &Json) -> String {
    match v {
        Value::Number(n) => py_num_str(n),
        other => py_repr(other),
    }
}

/// 截断 input_value 的 repr（超过 50 字符留首尾）。
fn trunc_repr(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= 50 {
        return s.into();
    }
    let head: String = chars[..25].iter().collect();
    let tail: String = chars[chars.len() - 24..].iter().collect();
    format!("{}...{}", head, tail)
}

fn py_type_name(v: &Json) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) => {
            if n.is_f64() {
                "float"
            } else {
                "int"
            }
        }
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// 校验错误的文本形式。
pub fn format_validation_error(title: &str, errs: &[ValErr]) -> String {
    let n = errs.len();
    let mut s = format!("{} validation error{} for {}", n, if n == 1 { "" } else { "s" }, title);
    for e in errs {
        let loc: Vec<String> = e.loc.iter().map(|p| match p {
            Value::String(s) => s.clone(),
            other => num_text(other),
        }).collect();
        s.push('\n');
        if loc.is_empty() {
            // 模型级错误没有 loc
        } else {
            s.push_str(&loc.join("."));
            s.push('\n');
        }
        s.push_str(&format!(
            "  {} [type={}, input_value={}, input_type={}]",
            e.msg,
            e.typ,
            trunc_repr(&py_repr(&e.input)),
            py_type_name(&e.input)
        ));
    }
    s
}

/// registry 风格的错误清单："loc: msg"（loc 为空时用 fallback）。
pub fn brief_errors(errs: &[ValErr], fallback: &str, n: usize) -> Vec<String> {
    errs.iter()
        .take(n)
        .map(|e| {
            let loc: Vec<String> = e.loc.iter().map(|p| match p {
                Value::String(s) => s.clone(),
                other => num_text(other),
            }).collect();
            let l = loc.join(".");
            format!("{}: {}", if l.is_empty() { fallback.to_string() } else { l }, e.msg)
        })
        .collect()
}

struct Cfg {
    strip: bool,
    allow_inf_nan: bool,
}

fn literal_msg(values: &[Json]) -> String {
    let parts: Vec<String> = values.iter().map(|v| match v {
        Value::String(s) => py_str_repr(s),
        other => num_text(other),
    }).collect();
    let body = if parts.len() <= 1 {
        parts.join("")
    } else {
        format!("{} or {}", parts[..parts.len() - 1].join(", "), parts[parts.len() - 1])
    };
    format!("Input should be {}", body)
}

fn type_tag(t: &TypeDesc) -> String {
    match t {
        TypeDesc::Any => "any".into(),
        TypeDesc::None => "none".into(),
        TypeDesc::Bool => "bool".into(),
        TypeDesc::Int => "int".into(),
        TypeDesc::Float => "float".into(),
        TypeDesc::Str => "str".into(),
        TypeDesc::Literal { values } => format!("literal[{}]", values.iter().map(|v| match v {
            Value::String(s) => py_str_repr(s),
            other => num_text(other),
        }).collect::<Vec<_>>().join(",")),
        TypeDesc::Union { of } => of.iter().map(type_tag).collect::<Vec<_>>().join("|"),
        TypeDesc::List { item } => format!("list[{}]", type_tag(item)),
        TypeDesc::Tuple { items } => format!("tuple[{}]", items.iter().map(type_tag).collect::<Vec<_>>().join(", ")),
        TypeDesc::Dict { key, value } => format!("dict[{},{}]", type_tag(key), type_tag(value)),
        TypeDesc::Model { name } => name.clone(),
        TypeDesc::Unknown { repr } => repr.clone(),
    }
}

fn validate_int(v: &Json, loc: &[Json]) -> Result<Json, Vec<ValErr>> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                return Ok(json!(i));
            }
            let f = n.as_f64().unwrap_or(0.0);
            if f.is_finite() && f == f.trunc() {
                return Ok(json!(f as i64));
            }
            if !f.is_finite() {
                return Err(vec![err(loc, "finite_number", "Input should be a finite number", v)]);
            }
            Err(vec![err(loc, "int_from_float", "Input should be a valid integer, got a number with a fractional part", v)])
        }
        Value::Bool(b) => Ok(json!(*b as i64)),
        Value::String(s) => match s.trim().parse::<i64>() {
            Ok(i) => Ok(json!(i)),
            Err(_) => Err(vec![err(loc, "int_parsing", "Input should be a valid integer, unable to parse string as an integer", v)]),
        },
        _ => Err(vec![err(loc, "int_type", "Input should be a valid integer", v)]),
    }
}

fn validate_float(v: &Json, loc: &[Json], cfg: &Cfg) -> Result<Json, Vec<ValErr>> {
    let f = match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::Bool(b) => *b as i64 as f64,
        Value::String(s) => match s.trim().parse::<f64>() {
            Ok(f) => f,
            Err(_) => return Err(vec![err(loc, "float_parsing", "Input should be a valid number, unable to parse string as a number", v)]),
        },
        _ => return Err(vec![err(loc, "float_type", "Input should be a valid number", v)]),
    };
    if !cfg.allow_inf_nan && !f.is_finite() {
        return Err(vec![err(loc, "finite_number", "Input should be a finite number", v)]);
    }
    Ok(json!(f))
}

fn validate_bool(v: &Json, loc: &[Json]) -> Result<Json, Vec<ValErr>> {
    match v {
        Value::Bool(b) => Ok(json!(*b)),
        Value::Number(n) => match n.as_f64() {
            Some(f) if f == 0.0 => Ok(json!(false)),
            Some(f) if f == 1.0 => Ok(json!(true)),
            _ => Err(vec![err(loc, "bool_parsing", "Input should be a valid boolean, unable to interpret input", v)]),
        },
        Value::String(s) => match s.trim().to_lowercase().as_str() {
            "0" | "off" | "f" | "false" | "n" | "no" => Ok(json!(false)),
            "1" | "on" | "t" | "true" | "y" | "yes" => Ok(json!(true)),
            _ => Err(vec![err(loc, "bool_parsing", "Input should be a valid boolean, unable to interpret input", v)]),
        },
        _ => Err(vec![err(loc, "bool_type", "Input should be a valid boolean", v)]),
    }
}

pub(super) fn validate_field_type(t: &TypeDesc, v: &Json, loc: &[Json]) -> Result<Json, Fail> {
    validate_type(t, v, loc, &Cfg { strip: false, allow_inf_nan: true })
}

fn validate_type(t: &TypeDesc, v: &Json, loc: &[Json], cfg: &Cfg) -> Result<Json, Fail> {
    let inv = |e: Vec<ValErr>| Fail::Invalid(e);
    match t {
        TypeDesc::Any | TypeDesc::Unknown { .. } => Ok(v.clone()),
        TypeDesc::None => {
            if v.is_null() {
                Ok(Value::Null)
            } else {
                Err(inv(vec![err(loc, "none_required", "Input should be None", v)]))
            }
        }
        TypeDesc::Bool => validate_bool(v, loc).map_err(inv),
        TypeDesc::Int => validate_int(v, loc).map_err(inv),
        TypeDesc::Float => validate_float(v, loc, cfg).map_err(inv),
        TypeDesc::Str => match v {
            Value::String(s) => Ok(json!(if cfg.strip { s.trim().to_string() } else { s.clone() })),
            _ => Err(inv(vec![err(loc, "string_type", "Input should be a valid string", v)])),
        },
        TypeDesc::Literal { values } => {
            for lv in values {
                let hit = match (lv, v) {
                    (Value::String(a), Value::String(b)) => a == b,
                    (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
                    (Value::Bool(a), Value::Bool(b)) => a == b,
                    _ => false,
                };
                if hit {
                    return Ok(lv.clone());
                }
            }
            Err(inv(vec![err(loc, "literal_error", literal_msg(values), v)]))
        }
        TypeDesc::Union { of } => {
            let non_null: Vec<&TypeDesc> = of.iter().filter(|t| !matches!(t, TypeDesc::None)).collect();
            let nullable = non_null.len() < of.len();
            if nullable && v.is_null() {
                return Ok(Value::Null);
            }
            if non_null.len() == 1 {
                return validate_type(non_null[0], v, loc, cfg);
            }
            // smart 模式：先找类型精确匹配的成员，再按顺序宽松尝试
            let exact = non_null.iter().position(|t| match (t, v) {
                (TypeDesc::Int, Value::Number(n)) => !n.is_f64(),
                (TypeDesc::Float, Value::Number(n)) => n.is_f64(),
                (TypeDesc::Str, Value::String(_)) => true,
                (TypeDesc::Bool, Value::Bool(_)) => true,
                (TypeDesc::List { .. } | TypeDesc::Tuple { .. }, Value::Array(_)) => true,
                (TypeDesc::Dict { .. } | TypeDesc::Model { .. }, Value::Object(_)) => true,
                (TypeDesc::Literal { values }, _) => values.contains(v),
                _ => false,
            });
            if let Some(i) = exact {
                if let Ok(r) = validate_type(non_null[i], v, loc, cfg) {
                    return Ok(r);
                }
            }
            let mut all = Vec::new();
            for m in &non_null {
                match validate_type(m, v, &with(loc, json!(type_tag(m))), cfg) {
                    Ok(r) => return Ok(r),
                    Err(Fail::Invalid(e)) => all.extend(e),
                    Err(c) => return Err(c),
                }
            }
            Err(inv(all))
        }
        TypeDesc::List { item } => {
            let Value::Array(a) = v else { return Err(inv(vec![err(loc, "list_type", "Input should be a valid list", v)])) };
            let mut out = Vec::new();
            let mut errs = Vec::new();
            for (i, x) in a.iter().enumerate() {
                match validate_type(item, x, &with(loc, json!(i)), cfg) {
                    Ok(r) => out.push(r),
                    Err(Fail::Invalid(e)) => errs.extend(e),
                    Err(c) => return Err(c),
                }
            }
            if errs.is_empty() {
                Ok(Value::Array(out))
            } else {
                Err(inv(errs))
            }
        }
        TypeDesc::Tuple { items } => {
            let Value::Array(a) = v else { return Err(inv(vec![err(loc, "tuple_type", "Input should be a valid tuple", v)])) };
            if a.len() > items.len() {
                return Err(inv(vec![err(loc, "too_long", format!("Tuple should have at most {} item{} after validation, not {}", items.len(), if items.len() == 1 { "" } else { "s" }, a.len()), v)]));
            }
            let mut out = Vec::new();
            let mut errs = Vec::new();
            for (i, t) in items.iter().enumerate() {
                match a.get(i) {
                    Some(x) => match validate_type(t, x, &with(loc, json!(i)), cfg) {
                        Ok(r) => out.push(r),
                        Err(Fail::Invalid(e)) => errs.extend(e),
                        Err(c) => return Err(c),
                    },
                    None => errs.push(err(&with(loc, json!(i)), "missing", "Field required", v)),
                }
            }
            if errs.is_empty() {
                Ok(Value::Array(out))
            } else {
                Err(inv(errs))
            }
        }
        TypeDesc::Dict { key, value } => {
            let Value::Object(m) = v else { return Err(inv(vec![err(loc, "dict_type", "Input should be a valid dictionary", v)])) };
            let mut out = Map::new();
            let mut errs = Vec::new();
            for (k, x) in m {
                let kk = match validate_type(key, &json!(k), &with(&with(loc, json!(k)), json!("[key]")), cfg) {
                    Ok(Value::String(s)) => s,
                    Ok(other) => crate::core::utils::as_str_lossy(&other),
                    Err(Fail::Invalid(e)) => {
                        errs.extend(e);
                        continue;
                    }
                    Err(c) => return Err(c),
                };
                match validate_type(value, x, &with(loc, json!(k)), cfg) {
                    Ok(r) => {
                        out.insert(kk, r);
                    }
                    Err(Fail::Invalid(e)) => errs.extend(e),
                    Err(c) => return Err(c),
                }
            }
            if errs.is_empty() {
                Ok(Value::Object(out))
            } else {
                Err(inv(errs))
            }
        }
        TypeDesc::Model { name } => validate_model_at(name, v, loc),
    }
}

fn check_constraints(f: &FieldDesc, v: &Json, loc: &[Json]) -> Vec<ValErr> {
    let c = &f.constraints;
    let mut out = Vec::new();
    if v.is_null() || c.is_empty() {
        return out;
    }
    if let Value::Number(n) = v {
        let x = n.as_f64().unwrap_or(0.0);
        if let Some(g) = c.get("gt") {
            if !(x > g.as_f64().unwrap_or(f64::NEG_INFINITY)) {
                out.push(err(loc, "greater_than", format!("Input should be greater than {}", num_text(g)), v));
            }
        }
        if let Some(g) = c.get("ge") {
            if !(x >= g.as_f64().unwrap_or(f64::NEG_INFINITY)) {
                out.push(err(loc, "greater_than_equal", format!("Input should be greater than or equal to {}", num_text(g)), v));
            }
        }
        if let Some(g) = c.get("lt") {
            if !(x < g.as_f64().unwrap_or(f64::INFINITY)) {
                out.push(err(loc, "less_than", format!("Input should be less than {}", num_text(g)), v));
            }
        }
        if let Some(g) = c.get("le") {
            if !(x <= g.as_f64().unwrap_or(f64::INFINITY)) {
                out.push(err(loc, "less_than_equal", format!("Input should be less than or equal to {}", num_text(g)), v));
            }
        }
    }
    if let Value::String(s) = v {
        let n = s.chars().count() as i64;
        if let Some(m) = c.get("min_length").and_then(|x| x.as_i64()) {
            if n < m {
                out.push(err(loc, "string_too_short", format!("String should have at least {} character{}", m, if m == 1 { "" } else { "s" }), v));
            }
        }
        if let Some(m) = c.get("max_length").and_then(|x| x.as_i64()) {
            if n > m {
                out.push(err(loc, "string_too_long", format!("String should have at most {} character{}", m, if m == 1 { "" } else { "s" }), v));
            }
        }
    }
    if let Value::Array(a) = v {
        let n = a.len() as i64;
        if let Some(m) = c.get("min_length").and_then(|x| x.as_i64()) {
            if n < m {
                out.push(err(loc, "too_short", format!("List should have at least {} item{} after validation, not {}", m, if m == 1 { "" } else { "s" }, n), v));
            }
        }
        if let Some(m) = c.get("max_length").and_then(|x| x.as_i64()) {
            if n > m {
                out.push(err(loc, "too_long", format!("List should have at most {} item{} after validation, not {}", m, if m == 1 { "" } else { "s" }, n), v));
            }
        }
    }
    if let Value::Object(o) = v {
        let n = o.len() as i64;
        if let Some(m) = c.get("min_length").and_then(|x| x.as_i64()) {
            if n < m {
                out.push(err(loc, "too_short", format!("Dictionary should have at least {} item{} after validation, not {}", m, if m == 1 { "" } else { "s" }, n), v));
            }
        }
    }
    out
}

/// StrictModel 的 before 校验：bool 不能静默强转为数值（ValueError → loc 为空）。
fn guard_numeric_bools(m: &ModelDesc, data: &Map) -> Option<String> {
    for f in &m.fields {
        let Some(v) = data.get(&f.name) else { continue };
        if v.is_null() {
            continue;
        }
        if v.is_boolean() && f.numeric && !f.allows_bool {
            return Some(format!("{} 须为数值类型，不能传布尔值 {}", f.name, py_repr(v)));
        }
        if let Value::Array(a) = v {
            if f.list_numeric_only && a.iter().any(|x| x.is_boolean()) {
                return Some(format!("{} 数组元素须为数值类型，不能包含布尔值", f.name));
            }
        }
        if let Value::Object(o) = v {
            if f.dict_numeric_only && o.values().any(|x| x.is_boolean()) {
                return Some(format!("{} 映射值须为数值类型，不能包含布尔值", f.name));
            }
        }
    }
    None
}

/// 按模型名校验一个对象，返回 dump 后的字段字典（声明顺序、含默认值）。
pub fn validate_model(name: &str, v: &Json) -> Result<Map, Fail> {
    validate_model_at(name, v, &[]).map(|j| j.as_object().cloned().unwrap_or_default())
}

fn validate_model_at(name: &str, v: &Json, loc: &[Json]) -> Result<Json, Fail> {
    let m = catalog().models.get(name).unwrap_or_else(|| panic!("模型目录缺 {}", name));
    let cfg = Cfg { strip: m.strip, allow_inf_nan: m.allow_inf_nan };
    let mut data = match v {
        Value::Object(o) => o.clone(),
        _ => return Err(Fail::Invalid(vec![err(loc, "model_type", format!("Input should be a valid dictionary or instance of {}", name), v)])),
    };
    // before 模型校验器
    if let Some(vd) = &m.variant {
        if data.get(&vd.payload_field).map(|x| x.is_null()).unwrap_or(false) {
            data.insert(vd.payload_field.clone(), json!({}));
        }
    }
    if m.strict_base {
        if let Some(msg) = guard_numeric_bools(m, &data) {
            return Err(Fail::Invalid(vec![err(loc, "value_error", format!("Value error, {}", msg), &Value::Object(data))]));
        }
    }
    let mut out = Map::new();
    let mut errs: Vec<ValErr> = Vec::new();
    for f in &m.fields {
        let key = f.alias.clone().unwrap_or_else(|| f.name.clone());
        let floc = with(loc, json!(key));
        match data.get(&key) {
            Some(raw) => {
                let raw = match custom_field_before(name, &f.name, raw) {
                    Ok(x) => x,
                    Err(msg) => {
                        errs.push(err(&floc, "value_error", format!("Value error, {}", msg), raw));
                        continue;
                    }
                };
                match validate_type(&f.ty, &raw, &floc, &cfg) {
                    Ok(val) => {
                        let ce = check_constraints(f, &val, &floc);
                        if !ce.is_empty() {
                            errs.extend(ce);
                            continue;
                        }
                        match custom_field_after(name, &f.name, &val) {
                            Ok(val) => {
                                out.insert(f.name.clone(), val);
                            }
                            Err(msg) => errs.push(err(&floc, "value_error", format!("Value error, {}", msg), &val)),
                        }
                    }
                    Err(Fail::Invalid(e)) => errs.extend(e),
                    Err(c) => return Err(c),
                }
            }
            None => {
                if f.required {
                    errs.push(err(&floc, "missing", "Field required", &Value::Object(data.clone())));
                } else if f.has_factory {
                    out.insert(f.name.clone(), f.factory.clone());
                } else {
                    out.insert(f.name.clone(), f.default.clone());
                }
            }
        }
    }
    if m.extra.as_deref() == Some("forbid") {
        let known: Vec<String> = m.fields.iter().map(|f| f.alias.clone().unwrap_or_else(|| f.name.clone())).collect();
        for (k, x) in &data {
            if !known.contains(k) {
                errs.push(err(&with(loc, json!(k)), "extra_forbidden", "Extra inputs are not permitted", x));
            }
        }
    }
    if !errs.is_empty() {
        return Err(Fail::Invalid(errs));
    }
    // after 模型校验器
    custom_model_after(name, m, &mut out).map_err(|e| match e {
        ModelErr::Command(s) => Fail::Command(s),
        ModelErr::Value(s) => Fail::Invalid(vec![err(loc, "value_error", format!("Value error, {}", s), &Value::Object(out.clone()))]),
    })?;
    Ok(Value::Object(out))
}

/// 格式化单个子模型的合法键清单（星号标注必填）。
pub fn format_allowed_keys(model: &str) -> String {
    let m = &catalog().models[model];
    if m.fields.is_empty() {
        return "无（请传 {} 或省略）".into();
    }
    m.fields
        .iter()
        .map(|f| if f.required || m.required_hints.contains(&f.name) { format!("{}*(必填)", f.name) } else { f.name.clone() })
        .collect::<Vec<_>>()
        .join(", ")
}

pub enum ModelErr {
    Command(String),
    Value(String),
}

// ---------------------------------------------------------------------------
// 手写校验器（字段级与模型级）
// ---------------------------------------------------------------------------

fn lower_str(v: &Json) -> Json {
    match v {
        Value::String(s) => json!(s.trim().to_lowercase()),
        o => o.clone(),
    }
}
fn upper_dir(v: &Json) -> Json {
    match v {
        Value::String(s) => json!(s.trim().to_uppercase()),
        o => o.clone(),
    }
}

fn parse_json_dict(v: &Json) -> Result<Json, String> {
    if let Value::String(s) = v {
        let s = s.trim();
        if s.is_empty() {
            return Err("字典参数不能为空字符串".into());
        }
        let parsed: Json = serde_json::from_str(s).map_err(|e| format!("无法解析 JSON 对象字符串：{}", json_err_msg(&e)))?;
        if !parsed.is_object() {
            return Err("JSON 字符串必须解析为对象字典 {...}".into());
        }
        return Ok(parsed);
    }
    Ok(v.clone())
}

/// serde_json 错误信息的简短类别（只取首句）。
fn json_err_msg(e: &serde_json::Error) -> String {
    match e.classify() {
        serde_json::error::Category::Eof => "Expecting value".into(),
        _ => {
            let s = e.to_string();
            s.split(" at line").next().unwrap_or(&s).to_string()
        }
    }
}

fn validate_machine_tier(v: &Json) -> Result<Json, String> {
    match v {
        Value::Null => Ok(Value::Null),
        Value::Bool(_) => Err("machine_tier 不能传布尔值，请传组装机实体名或正数速度倍率".into()),
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(0.0);
            if !f.is_finite() || f <= 0.0 {
                return Err("machine_tier 数值倍率必须为大于 0 的有限数".into());
            }
            Ok(json!(f))
        }
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                return Err("machine_tier 字符串不能为空".into());
            }
            Ok(json!(t))
        }
        o => Ok(o.clone()),
    }
}

fn validate_area_4(v: &Json) -> Result<Json, String> {
    if let Value::Array(a) = v {
        if a.len() == 4 {
            let f = |i: usize| a[i].as_f64().unwrap_or(0.0);
            if f(2) <= f(0) || f(3) <= f(1) {
                return Err("area 必须满足 x1 > x0 且 y1 > y0".into());
            }
        }
    }
    Ok(v.clone())
}

fn parse_xy_pair(v: &Json) -> Result<Json, String> {
    if let Value::Object(o) = v {
        let keys: std::collections::BTreeSet<&str> = o.keys().map(|s| s.as_str()).collect();
        if keys == ["x", "y"].into_iter().collect() {
            if o["x"].is_boolean() || o["y"].is_boolean() {
                return Err("坐标 x/y 不能为布尔值".into());
            }
            return Ok(json!([o["x"], o["y"]]));
        }
        return Err("坐标对象只接受 {'x': ..., 'y': ...} 或 [x, y]".into());
    }
    Ok(v.clone())
}

fn custom_field_before(model: &str, field: &str, v: &Json) -> Result<Json, String> {
    match (model, field) {
        ("WorldContextInitBusParams", "supply") => {
            if v.is_null() {
                return Ok(Value::Null);
            }
            let v = parse_json_dict(v)?;
            if let Value::Object(o) = &v {
                let mut clean = Map::new();
                for (k, val) in o {
                    if k.trim().is_empty() {
                        return Err(format!("supply 物品名必须为非空字符串：{}", py_str_repr(k)));
                    }
                    if val.is_boolean() || !val.is_number() {
                        return Err(format!("supply[{}] 速率须为数值，不能传 {}", py_str_repr(k), py_repr(val)));
                    }
                    let fv = val.as_f64().unwrap_or(0.0);
                    if !fv.is_finite() || fv < 0.0 {
                        return Err(format!("supply[{}] 速率须为非负有限数值：{}", py_str_repr(k), py_repr(val)));
                    }
                    clean.insert(k.trim().into(), json!(fv));
                }
                return Ok(Value::Object(clean));
            }
            Ok(v)
        }
        ("CalcRatioArgs" | "PlanModuleSpec", "machine_tier") => validate_machine_tier(v),
        ("LogisticsMiningSpec" | "LogisticsRailSegmentSpec", "direction") => Ok(upper_dir(v)),
        ("DefenseDemolisherKillboxSpec", "tier") => Ok(lower_str(v)),
        ("PlatformWaitCondition", "condition") => {
            if v.is_null() {
                Ok(Value::Null)
            } else {
                parse_json_dict(v)
            }
        }
        ("SpaceSetupRouteSpec", "from_planet" | "to_planet" | "layout_hint") => Ok(lower_str(v)),
        ("SpaceSetupRouteSpec", "items") => {
            let v = parse_json_dict(v)?;
            if let Value::Object(o) = &v {
                let mut clean = Map::new();
                for (k, val) in o {
                    if k.trim().is_empty() {
                        return Err(format!("items 物品名必须为非空字符串：{}", py_str_repr(k)));
                    }
                    let ok = matches!(val, Value::Number(n) if !n.is_f64() && n.as_i64().unwrap_or(0) > 0);
                    if !ok {
                        return Err(format!("items[{}] 运输数量必须为正整数，收到 {}", py_str_repr(k), py_repr(val)));
                    }
                    clean.insert(k.trim().into(), val.clone());
                }
                return Ok(Value::Object(clean));
            }
            Ok(v)
        }
        ("EngineerRosterItem" | "ManageEngineersSpawnSpec" | "ManageEngineersAddSpec" | "ManageEngineersAssignSpec", "role") => Ok(lower_str(v)),
        ("EngineerRosterItem", "home" | "position") => {
            if v.is_null() {
                Ok(Value::Null)
            } else {
                parse_xy_pair(v)
            }
        }
        ("ManageEngineersControlAgentSpec", "params") => {
            if v.is_null() {
                Ok(Value::Null)
            } else {
                parse_json_dict(v)
            }
        }
        _ => Ok(v.clone()),
    }
}

fn custom_field_after(model: &str, field: &str, v: &Json) -> Result<Json, String> {
    match (model, field) {
        ("PlanTerrainArgs", "area") | ("EngineerRosterItem" | "ManageEngineersSpawnSpec" | "ManageEngineersAddSpec" | "ManageEngineersAssignSpec", "area") => {
            if v.is_null() {
                Ok(Value::Null)
            } else {
                validate_area_4(v)
            }
        }
        _ => Ok(v.clone()),
    }
}

fn sv(m: &Map, k: &str) -> Option<String> {
    m.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from)
}
fn nn(m: &Map, k: &str) -> bool {
    m.get(k).map(|v| !v.is_null()).unwrap_or(false)
}

fn custom_model_after(model: &str, desc: &ModelDesc, out: &mut Map) -> Result<(), ModelErr> {
    let cmd = |s: String| Err(ModelErr::Command(s));
    match model {
        "ObserveSupplyPointsParams" => {
            let (it, itn) = (sv(out, "item"), sv(out, "item_name"));
            if let (Some(a), Some(b)) = (&it, &itn) {
                if a != b {
                    return cmd(format!("world_observe(scope='supply_points') 请勿同时传入不同的 item={} 与 item_name={}", py_str_repr(a), py_str_repr(b)));
                }
            }
            if it.is_none() && itn.is_none() {
                return cmd(format!("world_observe(scope='supply_points') 缺少必填 params 字段：item（必须在 params 中提供 item；允许的键：{}）", format_allowed_keys(model)));
            }
        }
        "WorldContextCreateDistrictParams" | "WorldContextInitBusParams" => {
            if nn(out, "origin_x") != nn(out, "origin_y") {
                let act = if model == "WorldContextCreateDistrictParams" { "create_district" } else { "init_bus" };
                return cmd(format!("world_context(action='{}') origin_x 与 origin_y 必须同时填写或同时留空", act));
            }
        }
        "PlanModuleSpec" => {
            if let (Some(a), Some(b)) = (out.get("target_rate").and_then(|v| v.as_f64()), out.get("rate").and_then(|v| v.as_f64())) {
                if (a - b).abs() > 1e-9 {
                    return cmd(format!("plan_factory(goal_type='module') 请勿同时传入不同的 target_rate={} 与 rate={}", py_float_str(a), py_float_str(b)));
                }
            }
        }
        "PlanHighBeaconSpec" => {
            if nn(out, "rate") && nn(out, "machines") {
                return cmd("plan_factory(goal_type='high_beacon') 请勿同时传入 rate 与 machines（二选一，避免 rate 被忽略）".into());
            }
        }
        "LogisticsRailStationSpec" => {
            let kind = sv(out, "kind").unwrap_or_default();
            if (kind == "load" || kind == "unload") && sv(out, "item").is_none() {
                return cmd(format!("plan_logistics(kind='rail_station') 缺少必填 spec 字段：item（kind={} 时必须提供装卸物品名 item；允许的键：{}）", py_str_repr(&kind), format_allowed_keys(model)));
            }
            if kind == "refuel" && nn(out, "item") {
                return cmd("plan_logistics(kind='rail_station') kind='refuel' 不使用 item（指定燃料请用 fuel_item）".into());
            }
            if nn(out, "x") != nn(out, "y") {
                return cmd("plan_logistics(kind='rail_station') x 与 y 必须同时填写或同时留空".into());
            }
        }
        "LogisticsRobonetSpec" => {
            let has_xy = ["x0", "y0", "x1", "y1"].iter().any(|k| nn(out, k));
            if nn(out, "area") && has_xy {
                return cmd("plan_logistics(kind='robonet') 请勿同时传入 area 与 x0/y0/x1/y1（二选一，避免部分坐标被忽略）".into());
            }
            if !nn(out, "area") && ["x0", "y0", "x1", "y1"].iter().any(|k| !nn(out, k)) {
                let missing: Vec<&str> = ["x0", "y0", "x1", "y1"].into_iter().filter(|k| !nn(out, k)).collect();
                return cmd(format!("plan_logistics(kind='robonet') 缺少必填 spec 字段：{}（必填：area=[x0,y0,x1,y1] 或 x0, y0, x1, y1；允许的键：{}）", missing.join(", "), format_allowed_keys(model)));
            }
            let coords: Vec<i64> = if nn(out, "area") {
                out["area"].as_array().cloned().unwrap_or_default().iter().map(|v| v.as_f64().unwrap_or(0.0) as i64).collect()
            } else {
                ["x0", "y0", "x1", "y1"].iter().map(|k| out[*k].as_f64().unwrap_or(0.0) as i64).collect()
            };
            if coords.len() >= 4 && (coords[2] <= coords[0] || coords[3] <= coords[1]) {
                return cmd("plan_logistics(kind='robonet') 区域必须满足 x1 > x0 且 y1 > y0".into());
            }
        }
        "SpaceSetupRouteSpec" => {
            if out.get("from_planet") == out.get("to_planet") {
                return cmd(format!("space_ops(action='setup_route') from_planet 与 to_planet 不能是同一颗星球（{}）", sv(out, "from_planet").unwrap_or_default()));
            }
        }
        "ExecuteSetResearchOptions" => {
            let (a, b) = (sv(out, "tech_name"), sv(out, "tech"));
            if let (Some(x), Some(y)) = (&a, &b) {
                if x != y {
                    return cmd(format!("execute_plan(options.action='set_research') 请勿同时传入不同的 tech_name={} 与 tech={}", py_str_repr(x), py_str_repr(y)));
                }
            }
            if a.is_none() && b.is_none() {
                return cmd(format!("execute_plan(options.action='set_research') 缺少必填 options 字段：tech_name（需指定 tech_name 或 tech；允许的键：{}）", format_allowed_keys(model)));
            }
        }
        "EngineerRosterItem" => {
            if nn(out, "position") && (nn(out, "x") || nn(out, "y")) {
                return Err(ModelErr::Value("请勿同时传入 position 与 x/y".into()));
            }
        }
        "ManageEngineersSpawnSpec" => {
            if nn(out, "roster") && (nn(out, "count") || nn(out, "role")) {
                return cmd("manage_engineers(action='spawn') 请勿同时传入 roster 与 count/role（二选一）".into());
            }
            if !nn(out, "roster") && (!nn(out, "count") || !nn(out, "role")) {
                return cmd(format!("manage_engineers(action='spawn') 必须显式提供 roster，或同时提供 count 与 role（严守 C5 玩家主权，绝不自动猜测编组；允许的键：{}）", format_allowed_keys(model)));
            }
        }
        "ManageEngineersControlAgentSpec" => {
            let (a, b) = (sv(out, "agent_action"), sv(out, "action"));
            if let (Some(x), Some(y)) = (&a, &b) {
                if x != y {
                    return cmd(format!("manage_engineers(action='control_agent') 请勿同时传入不同的 agent_action={} 与 action={}", py_str_repr(x), py_str_repr(y)));
                }
            }
        }
        _ => {}
    }
    // VariantArgsModel：校验判别分支负载（registry.validate_payload）
    if let Some(vd) = &desc.variant {
        let parsed = super::registry::validate_variant(vd, out)?;
        out.insert("__payload__".into(), parsed);
    }
    Ok(())
}
