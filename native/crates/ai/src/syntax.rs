//! Local punctuation recovery for completed script replies. Never infer a missing
//! value, finish a truncated document or edit the bytes inside a JSON string.
use crate::{AiError, Result};
use serde_json::Value;

pub(super) fn decode(text: &str, allow_repair: bool) -> Result<Value> {
    let invalid = || AiError::Invalid("assistant content must be JSON");
    let bytes = text.as_bytes();
    let mut start = 0;
    let mut fixed = Vec::new();
    let mut keys = 0;
    let mut quoted = false;
    let mut escaped = false;
    let mut previous = None;
    let mut before_comma = None;
    for (i, &byte) in bytes.iter().enumerate() {
        if quoted {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                quoted = false;
            }
            continue;
        }
        match byte {
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            b'"' => quoted = true,
            b':' => keys += 1,
            b',' => before_comma = previous,
            b'}' | b']' if allow_repair => {
                if let Some((b',', comma)) = previous
                    && !matches!(before_comma, Some((b'[' | b'{', _)))
                {
                    fixed.extend_from_slice(&bytes[start..comma]);
                    start = comma + 1;
                }
            }
            b'{' if allow_repair && matches!(previous, Some((b'}', _))) => {
                fixed.extend_from_slice(&bytes[start..i]);
                fixed.push(b',');
                start = i;
            }
            _ => {}
        }
        previous = Some((byte, i));
    }
    let input = if start == 0 {
        bytes
    } else {
        fixed.extend_from_slice(&bytes[start..]);
        &fixed
    };
    let value = serde_json::from_slice(input).map_err(|_| invalid())?;
    // A valid document has one colon outside strings per object member.
    // serde_json otherwise silently replaces duplicate keys (including escaped ones).
    if keys != members(&value) {
        return Err(AiError::Invalid("ambiguous object keys"));
    }
    Ok(value)
}

fn members(value: &Value) -> usize {
    match value {
        Value::Object(map) => map.len() + map.values().map(members).sum::<usize>(),
        Value::Array(rows) => rows.iter().map(members).sum(),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn preserves_quoted_punctuation_unicode_and_values() {
        let text = r#"{"rows":[{"id":1,"text_vi":"雪 \"},{\" \\ : ,] 😄",} {"id":2,"flag":false,"tag":null}, ],}"#;
        assert!(decode(text, false).is_err());
        assert_eq!(
            decode(text, true).unwrap(),
            json!({"rows":[
                {"id":1,"text_vi":"雪 \"},{\" \\ : ,] 😄"}, {"id":2,"flag":false,"tag":null}
            ]})
        );
    }

    #[test]
    fn refuses_truncation_missing_values_and_duplicate_keys() {
        for text in [
            r#"{"text_vi":"unfinished"#,
            r#"{"a":1"#,
            r#"{"a":,}"#,
            r#"{"a":1,,}"#,
            r#"{,}"#,
            r#"{"a":[,]}"#,
            r#"{"a":[1,,2]}"#,
            r#"{"a":true,"\u0061":false,}"#,
            r#"{"a":1}{"a":2}"#,
        ] {
            assert!(decode(text, true).is_err(), "{text}");
        }
    }
}
