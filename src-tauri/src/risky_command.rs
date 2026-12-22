//! This is a host approval path, never an executable alias in the tool broker.
use serde_json::{Value, json};
use solar_agent_core::ToolDefinition;

pub(super) const NAME: &str = "risky_command";
const MAX_COMMAND: usize = 16_384;
const MAX_REASON: usize = 2_048;

pub(super) fn definition(shell: &ToolDefinition) -> ToolDefinition {
    let mut input_schema = shell.input_schema.clone();
    input_schema["properties"]["reason"] = json!({
        "type": "string",
        "description": "Explain what the command changes, what could go wrong and why it is needed. Mention a safer option if useful. Use plain language, up to 2048 bytes. No secrets."
    });
    input_schema["properties"]["command"]["description"] = json!(
        "Exact shell command to show and run once, up to 16384 bytes. Use vault names for secrets."
    );
    input_schema["required"] = json!(["command", "reason"]);
    ToolDefinition {
        name: NAME.into(),
        description: "Use whenever you consider an authorized shell command risky. Submit it alone with the reason. Solar shows the risk and command and waits for explicit one-time approval, even in Trusted mode. Approval runs the displayed command with shell_run permissions and returns its result. Denial ends the run. Never retry a denied command through another tool.".into(),
        input_schema,
    }
}

fn visible(text: &str, max: usize) -> bool {
    !text.trim().is_empty()
        && text.len() <= max
        && !text.chars().any(|c| {
            (c.is_control() && !matches!(c, '\n' | '\t'))
                || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
}

/// Review must be complete. Don't run an original that differs from the
/// displayed copy, or accept unsupported parameters the card cannot show.
pub(super) fn validate_review(original: &Value, review: &Value) -> Result<(), String> {
    if review != original {
        return Err("Solar cannot show the full risky command for review. Use vault references instead of secret values.".into());
    }
    let args = review.as_object().ok_or("Missing risky command details")?;
    if args.keys().any(|key| {
        !matches!(
            key.as_str(),
            "command" | "reason" | "workingDirectory" | "shell" | "timeoutSeconds" | "secrets"
        )
    }) {
        return Err("Unexpected risky command fields. Nothing ran.".into());
    }
    for (key, max) in [
        ("command", MAX_COMMAND),
        ("reason", MAX_REASON),
        ("workingDirectory", 4096),
        ("shell", 4096),
    ] {
        if matches!(key, "shell" | "workingDirectory") && !args.contains_key(key) {
            continue;
        }
        if !review[key]
            .as_str()
            .is_some_and(|value| visible(value, max))
        {
            return Err(format!(
                "Risky command review needs visible {key} text of up to {max} bytes."
            ));
        }
    }
    if args.contains_key("timeoutSeconds")
        && !review["timeoutSeconds"]
            .as_u64()
            .is_some_and(|s| (1..=3600).contains(&s))
    {
        return Err("Risky command timeout must be between 1 and 3600 seconds.".into());
    }
    for name in crate::vault_use::names(review)? {
        if !name.as_bytes()[0].is_ascii_uppercase()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
        {
            return Err("Use the exact secret names returned by vault_list.".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_full_unmodified_command_can_be_reviewed() {
        let args = json!({"reason":"Changes a test file","command":"printf 'hello'\n",
            "workingDirectory":".","secrets":["TEST_FILE"],"timeoutSeconds":1});
        validate_review(&args, &args).unwrap();
        let mut masked = args.clone();
        masked["command"] = json!("<redacted>");
        assert!(validate_review(&args, &masked).is_err());
        for (field, value) in [
            ("reason", json!("  ")),
            ("command", json!("echo \u{202e}")),
            ("command", json!("x".repeat(MAX_COMMAND + 1))),
            ("shell", json!(["sh"])),
            ("workingDirectory", json!("a\rb")),
            ("env", json!({"A":"B"})),
            ("timeoutSeconds", json!(3601)),
            ("secrets", json!(["invalid name"])),
        ] {
            let mut invalid = args.clone();
            invalid[field] = value;
            assert!(validate_review(&invalid, &invalid).is_err(), "{field}");
        }
    }
}
