//! Validation shared by desktop tools and the remote-only mobile companion.
pub(crate) fn validate_id(value: &str) -> Result<(), String> {
    if value.is_empty()
        || value.len() > 80
        || !value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        return Err("Invalid identifier".into());
    }
    Ok(())
}

pub(crate) fn validate_text(value: &str, name: &str, max: usize) -> Result<(), String> {
    if value.trim().is_empty() || value.len() > max {
        return Err(format!("{name} must contain between 1 and {max} bytes"));
    }
    Ok(())
}
