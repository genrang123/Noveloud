use crate::{AiError, Result};
use reader_script::prompt;
use serde_json::Value;

#[derive(Clone)]
pub struct Prompt {
    pub kind: String,
    pub instruction: String,
    /// Semantic input used by validators and receipt fingerprints.
    pub payload: Value,
    pub schema: Value,
}

/// Python script_pipeline._digest(*values) over its complete argument tuple.
pub fn fingerprint(values: &[Value]) -> Result<String> {
    prompt::request_digest(values).map_err(|_| AiError::Input("invalid fingerprint data"))
}

/// Prepare generation JSON using the same policy as native script analysis and reconciliation.
pub fn prepare_prompt(prompt: &Prompt) -> Result<(String, Value)> {
    if prompt.instruction.trim().is_empty() {
        return Err(AiError::Input("empty instruction"));
    }
    let payload = prompt
        .payload
        .as_object()
        .ok_or(AiError::Input("payload must be an object"))?;
    let (instruction, packed) =
        prompt::prepare_prompt(&prompt.kind, prompt.instruction.trim(), payload);
    Ok((instruction, Value::Object(packed)))
}
