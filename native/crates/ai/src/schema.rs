use crate::{AiError, Result};
use serde_json::Value;

// Supported vocabulary of the Python structured generation schemas. Refuse unsupported
// constraints before sending, so a caller never pays for a contract we cannot enforce.
pub(crate) fn check(schema: &Value) -> Result<()> {
    let obj = schema
        .as_object()
        .ok_or(AiError::Input("schema must be an object"))?;
    for (key, v) in obj {
        let valid = match key.as_str() {
            "type" => {
                let known = |v: &Value| {
                    matches!(
                        v.as_str(),
                        Some(
                            "null"
                                | "boolean"
                                | "number"
                                | "integer"
                                | "string"
                                | "object"
                                | "array"
                        )
                    )
                };
                known(v)
                    || v.as_array()
                        .is_some_and(|a| !a.is_empty() && a.iter().all(known))
            }
            "properties" => v
                .as_object()
                .is_some_and(|p| p.values().all(|s| check(s).is_ok())),
            "items" => check(v).is_ok(),
            "additionalProperties" => v.is_boolean() || check(v).is_ok(),
            "required" => v.as_array().is_some_and(|a| a.iter().all(Value::is_string)),
            "enum" => v.is_array(),
            "minLength" | "minItems" => v.is_u64(),
            "const" | "description" | "title" => true,
            _ => false,
        };
        if !valid {
            return Err(AiError::Input("invalid or unsupported schema constraint"));
        }
    }
    Ok(())
}

pub(crate) fn optional(s: &Value) -> bool {
    s["properties"].as_object().is_some_and(|p| {
        p.iter().any(|(k, v)| {
            !s["required"]
                .as_array()
                .is_some_and(|r| r.iter().any(|n| n.as_str() == Some(k)))
                || optional(v)
        })
    }) || s.get("items").is_some_and(optional)
        || s.get("additionalProperties").is_some_and(optional)
}

pub(crate) fn validate(v: &Value, s: &Value) -> Result<()> {
    let matches = |t: &Value| match t.as_str() {
        Some("null") => v.is_null(),
        Some("boolean") => v.is_boolean(),
        Some("number") => v.is_number(),
        Some("integer") => v.is_i64() || v.is_u64(),
        Some("string") => v.is_string(),
        Some("object") => v.is_object(),
        Some("array") => v.is_array(),
        _ => false,
    };
    if s.get("type")
        .is_some_and(|t| !matches(t) && !t.as_array().is_some_and(|a| a.iter().any(matches)))
        || s.get("const").is_some_and(|k| k != v)
        || s["enum"].as_array().is_some_and(|e| !e.contains(v))
    {
        return Err(AiError::Invalid("schema type or allowed value"));
    }
    if let Some(text) = v.as_str()
        && (text.chars().count() as u64) < s["minLength"].as_u64().unwrap_or(0)
    {
        return Err(AiError::Invalid("string length"));
    }
    if let Some(a) = v.as_array() {
        if (a.len() as u64) < s["minItems"].as_u64().unwrap_or(0) {
            return Err(AiError::Invalid("array length"));
        }
        if let Some(item) = s.get("items") {
            for row in a {
                validate(row, item)?;
            }
        }
    }
    if let Some(obj) = v.as_object() {
        if s["required"].as_array().is_some_and(|r| {
            r.iter()
                .any(|k| !obj.contains_key(k.as_str().unwrap_or_default()))
        }) {
            return Err(AiError::Invalid("missing required field"));
        }
        for (key, item) in obj {
            if let Some(sub) = s["properties"].get(key) {
                validate(item, sub)?;
            } else if s["additionalProperties"] == false {
                return Err(AiError::Invalid("unexpected response field"));
            } else if s["additionalProperties"].is_object() {
                validate(item, &s["additionalProperties"])?;
            }
        }
    }
    Ok(())
}
