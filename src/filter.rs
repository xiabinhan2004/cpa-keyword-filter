use crate::config::Rule;

struct Filter<'a> {
    rules: &'a [Rule],
    protect_opaque_tokens: bool,
}
use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD},
    Engine as _,
};
use serde_json::Value;

fn opaque_token(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    if lower.contains("://") || lower.starts_with("data:") || lower.starts_with("mailto:") {
        return true;
    }
    let core = token.trim_matches(|c: char| {
        !c.is_ascii_alphanumeric() && !matches!(c, '+' | '/' | '_' | '-' | '=')
    });
    core.len() >= 16
        && core.is_ascii()
        && !core.chars().all(|c| c.is_ascii_digit())
        && (STANDARD.decode(core).is_ok()
            || STANDARD_NO_PAD.decode(core).is_ok()
            || URL_SAFE.decode(core).is_ok()
            || URL_SAFE_NO_PAD.decode(core).is_ok())
}

fn replace_protected(input: &str, from: &str, to: &str) -> String {
    if from.is_empty() {
        return input.to_owned();
    }
    let mut ranges = Vec::new();
    let mut start = 0;
    for (index, ch) in input.char_indices() {
        if ch.is_whitespace() {
            if start < index && opaque_token(&input[start..index]) {
                ranges.push((start, index));
            }
            start = index + ch.len_utf8();
        }
    }
    if start < input.len() && opaque_token(&input[start..]) {
        ranges.push((start, input.len()));
    }
    if ranges.is_empty() {
        return input.replace(from, to);
    }
    let mut output = String::with_capacity(input.len());
    let mut cursor = 0;
    for (protected_start, protected_end) in ranges {
        if cursor < protected_start {
            output.push_str(&input[cursor..protected_start].replace(from, to));
        }
        output.push_str(&input[protected_start..protected_end]);
        cursor = protected_end;
    }
    if cursor < input.len() {
        output.push_str(&input[cursor..].replace(from, to));
    }
    output
}

fn replace_text(value: &mut Value, filter: &Filter<'_>) -> bool {
    let Some(text) = value.as_str() else {
        return false;
    };
    let mut output = text.to_owned();
    for rule in filter.rules {
        output = if filter.protect_opaque_tokens {
            replace_protected(&output, &rule.from, &rule.to)
        } else {
            output.replace(&rule.from, &rule.to)
        };
    }
    if output == text {
        false
    } else {
        *value = Value::String(output);
        true
    }
}

fn content(value: &mut Value, filter: &Filter<'_>) -> bool {
    if value.is_string() {
        return replace_text(value, filter);
    }
    let mut changed = false;
    if let Some(blocks) = value.as_array_mut() {
        for block in blocks {
            let Some(obj) = block.as_object_mut() else {
                continue;
            };
            let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
            match kind {
                "text" | "input_text" | "output_text" => {
                    if let Some(text) = obj.get_mut("text") {
                        changed |= replace_text(text, filter);
                    }
                }
                "tool_result" => {
                    if let Some(contents) = obj.get_mut("content") {
                        changed |= content(contents, filter);
                    }
                }
                _ => {}
            }
        }
    }
    changed
}

fn schema(value: &mut Value, filter: &Filter<'_>) -> bool {
    let Some(obj) = value.as_object_mut() else {
        return false;
    };
    let mut changed = obj
        .get_mut("description")
        .is_some_and(|v| replace_text(v, filter));
    for key in [
        "properties",
        "patternProperties",
        "$defs",
        "definitions",
        "dependentSchemas",
    ] {
        if let Some(map) = obj.get_mut(key).and_then(Value::as_object_mut) {
            for node in map.values_mut() {
                changed |= schema(node, filter);
            }
        }
    }
    for key in [
        "items",
        "additionalProperties",
        "unevaluatedProperties",
        "propertyNames",
        "contains",
        "not",
        "if",
        "then",
        "else",
        "contentSchema",
        "additionalItems",
    ] {
        if let Some(node) = obj.get_mut(key) {
            if let Some(items) = node.as_array_mut() {
                for item in items {
                    changed |= schema(item, filter);
                }
            } else {
                changed |= schema(node, filter);
            }
        }
    }
    for key in ["allOf", "anyOf", "oneOf", "prefixItems"] {
        if let Some(nodes) = obj.get_mut(key).and_then(Value::as_array_mut) {
            for node in nodes {
                changed |= schema(node, filter);
            }
        }
    }
    changed
}

fn tool_declaration(value: &mut Value, filter: &Filter<'_>) -> bool {
    let Some(obj) = value.as_object_mut() else {
        return false;
    };
    let mut changed = obj
        .get_mut("description")
        .is_some_and(|v| replace_text(v, filter));
    for key in [
        "parameters",
        "input_schema",
        "parametersJsonSchema",
        "parameters_json_schema",
    ] {
        if let Some(node) = obj.get_mut(key) {
            changed |= schema(node, filter);
        }
    }
    changed
}

fn tools(root: &mut Value, filter: &Filter<'_>) -> bool {
    let Some(tool_values) = root.get_mut("tools").and_then(Value::as_array_mut) else {
        return false;
    };
    let mut changed = false;
    for tool in tool_values {
        let Some(obj) = tool.as_object_mut() else {
            continue;
        };
        let kind = obj
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if kind == "function" {
            if let Some(function) = obj.get_mut("function") {
                changed |= tool_declaration(function, filter);
            } else {
                changed |= tool_declaration(tool, filter);
            }
        } else if kind.is_empty() && obj.contains_key("input_schema") {
            changed |= tool_declaration(tool, filter);
        } else {
            for key in ["functionDeclarations", "function_declarations"] {
                if let Some(declarations) = obj.get_mut(key).and_then(Value::as_array_mut) {
                    for declaration in declarations {
                        changed |= tool_declaration(declaration, filter);
                    }
                }
            }
        }
    }
    changed
}

fn messages(root: &mut Value, filter: &Filter<'_>) -> bool {
    let mut changed = false;
    if let Some(system) = root.get_mut("system") {
        changed |= content(system, filter);
    }
    if let Some(messages) = root.get_mut("messages").and_then(Value::as_array_mut) {
        for message in messages {
            if let Some(obj) = message.as_object_mut() {
                if matches!(
                    obj.get("role").and_then(Value::as_str),
                    Some("system" | "developer" | "user" | "assistant" | "tool")
                ) {
                    if let Some(value) = obj.get_mut("content") {
                        changed |= content(value, filter);
                    }
                }
            }
        }
    }
    changed
}

fn responses(root: &mut Value, filter: &Filter<'_>) -> bool {
    let mut changed = false;
    if let Some(value) = root.get_mut("instructions") {
        changed |= replace_text(value, filter);
    }
    if let Some(input) = root.get_mut("input") {
        if input.is_string() {
            changed |= replace_text(input, filter);
        } else if let Some(items) = input.as_array_mut() {
            for item in items {
                let Some(obj) = item.as_object_mut() else {
                    continue;
                };
                let kind = obj
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if matches!(kind.as_str(), "" | "message") && obj.get("role").is_some() {
                    if let Some(value) = obj.get_mut("content") {
                        changed |= content(value, filter);
                    }
                } else if kind == "input_text" {
                    if let Some(text) = obj.get_mut("text") {
                        changed |= replace_text(text, filter);
                    }
                } else if kind == "function_call_output" {
                    if let Some(output) = obj.get_mut("output") {
                        changed |= content(output, filter);
                    }
                }
            }
        }
    }
    changed
}

fn gemini_content(value: &mut Value, filter: &Filter<'_>) -> bool {
    let mut changed = false;
    if let Some(parts) = value.get_mut("parts").and_then(Value::as_array_mut) {
        for part in parts {
            let Some(obj) = part.as_object_mut() else {
                continue;
            };
            if obj.contains_key("functionCall")
                || obj.contains_key("function_call")
                || obj.contains_key("functionResponse")
                || obj.contains_key("function_response")
                || obj.contains_key("inlineData")
                || obj.contains_key("inline_data")
                || obj.contains_key("fileData")
                || obj.contains_key("file_data")
            {
                continue;
            }
            if let Some(text) = obj.get_mut("text") {
                changed |= replace_text(text, filter);
            }
        }
    }
    changed
}

fn gemini(root: &mut Value, filter: &Filter<'_>) -> bool {
    let mut changed = false;
    for key in ["systemInstruction", "system_instruction"] {
        if let Some(system) = root.get_mut(key) {
            changed |= gemini_content(system, filter);
        }
    }
    if let Some(contents) = root.get_mut("contents").and_then(Value::as_array_mut) {
        for item in contents {
            changed |= gemini_content(item, filter);
        }
    }
    changed
}

pub fn apply_for_format(
    root: &mut Value,
    format: &str,
    rules: &[Rule],
    protect_opaque_tokens: bool,
) -> Result<bool, &'static str> {
    if !root.is_object() {
        return Err("request body must be a JSON object");
    }
    let filter = Filter {
        rules,
        protect_opaque_tokens,
    };
    let mut changed = match format {
        "openai" | "claude" => messages(root, &filter),
        "openai-response" => responses(root, &filter),
        "gemini" => gemini(root, &filter),
        _ => return Err("unsupported source format"),
    };
    changed |= tools(root, &filter);
    Ok(changed)
}
