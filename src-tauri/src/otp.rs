//! Import authenticator setup keys locally. Only the active code is resolved for a tool.
use chrono::Utc;
use totp_rs::{Algorithm, Builder, Secret, Totp};
use zeroize::Zeroizing;

pub(crate) const INVALID: &str =
    "Enter a valid Base32 setup key or a 30-second otpauth://totp/ link.";
const PERIOD: u64 = 30;

fn key(input: &str) -> Result<Zeroizing<String>, String> {
    let mut text = Zeroizing::new(input.to_owned());
    text.retain(|c| !c.is_ascii_whitespace() && c != '-');
    text.make_ascii_uppercase();
    let len = text.trim_end_matches('=').len();
    if text.len() != len && text.len() - len != (8 - len % 8) % 8 {
        return Err(INVALID.into());
    }
    text.truncate(len);
    // Existing authenticator services sometimes issue 80-bit keys. Import
    // those as-is. Never truncate, pad or generate a replacement key.
    if !(16..=1024).contains(&len)
        || !text
            .bytes()
            .all(|c| c.is_ascii_uppercase() || (b'2'..=b'7').contains(&c))
    {
        return Err(INVALID.into());
    }
    let secret = Secret::try_from_base32(text.as_str()).map_err(|_| INVALID)?;
    if Zeroizing::new(secret.to_base32()) != text {
        return Err(INVALID.into());
    }
    Ok(text)
}

/// Retain no label, issuer, account address or other URL metadata.
pub(crate) fn normalize(input: &str) -> Result<Zeroizing<String>, String> {
    let input = input.trim();
    let mut algorithm = Algorithm::SHA1;
    let mut digits = 6;
    let seed = if input.contains(':') {
        let (path, query) = input.split_once('?').ok_or(INVALID)?;
        if !path
            .get(..15)
            .is_some_and(|p| p.eq_ignore_ascii_case("otpauth://totp/"))
            || input.contains('#')
            || input.chars().any(char::is_control)
        {
            return Err(INVALID.into());
        }
        let mut seen = std::collections::HashSet::new();
        let mut seed = None;
        for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
            let name = name.to_ascii_lowercase();
            let value = Zeroizing::new(value.into_owned());
            if !seen.insert(name.clone()) {
                return Err(INVALID.into());
            }
            match name.as_str() {
                "secret" => seed = Some(key(&value)?),
                "algorithm" => {
                    algorithm = match value.to_ascii_uppercase().as_str() {
                        "SHA1" => Algorithm::SHA1,
                        "SHA256" => Algorithm::SHA256,
                        "SHA512" => Algorithm::SHA512,
                        _ => return Err(INVALID.into()),
                    }
                }
                "digits" => {
                    digits = match value.as_str() {
                        "6" => 6,
                        "8" => 8,
                        _ => return Err(INVALID.into()),
                    }
                }
                "period" if value.as_str() != "30" => return Err(INVALID.into()),
                "counter" | "encoder" => return Err(INVALID.into()),
                _ => (),
            }
        }
        seed.ok_or(INVALID)?
    } else {
        key(input)?
    };
    Ok(Zeroizing::new(format!(
        "{algorithm}:{digits}:{}",
        seed.as_str()
    )))
}

fn generator(stored: &str) -> Result<(Totp, &str), String> {
    let mut params = stored.splitn(3, ':');
    let algorithm: Algorithm = params.next().ok_or(INVALID)?.parse().map_err(|_| INVALID)?;
    let digits = match params.next() {
        Some("6") => 6,
        Some("8") => 8,
        _ => return Err(INVALID.into()),
    };
    let seed = params.next().ok_or(INVALID)?;
    let secret = Secret::try_from_base32(seed).map_err(|_| INVALID)?;
    let length = secret.as_bytes().len();
    if length < 10 {
        return Err(INVALID.into());
    }
    let builder = Builder::new()
        .with_secret(secret)
        .with_algorithm(algorithm)
        .with_digits(digits)
        .with_step_duration(PERIOD);
    let totp = if length < 16 {
        builder.build_noncompliant()
    } else {
        builder.build().map_err(|_| INVALID)?
    };
    Ok((totp, seed))
}

pub(crate) fn code(stored: &str) -> Result<Zeroizing<String>, String> {
    Ok(Zeroizing::new(
        generator(stored)?
            .0
            .generate(Utc::now().timestamp() as u64)
            .to_string(),
    ))
}

pub(crate) fn redactions(stored: &str) -> Vec<Zeroizing<String>> {
    let Ok((totp, seed)) = generator(stored) else {
        return vec![];
    };
    let now = Utc::now().timestamp() as u64;
    let mut values = vec![
        Zeroizing::new(seed.to_owned()),
        Zeroizing::new(seed.to_ascii_lowercase()),
    ];
    for t in [now.saturating_sub(PERIOD), now, now + PERIOD] {
        values.push(Zeroizing::new(totp.generate(t).to_string()));
    }
    values
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn authenticator_rfc6238_vectors_and_redaction() {
        for (algorithm, len, expected) in [
            ("SHA1", 20, "94287082"),
            ("SHA256", 32, "46119246"),
            ("SHA512", 64, "90693936"),
        ] {
            let seed = Secret::new(
                "1234567890".repeat(7).into_bytes()[..len]
                    .to_vec()
                    .into_boxed_slice(),
            )
            .to_base32();
            let uri = format!(
                "otpauth://totp/ignored?issuer=hidden&secret={seed}&algorithm={algorithm}&digits=8&period=30"
            );
            let stored = normalize(&uri).unwrap();
            assert!(!stored.contains("ignored") && !stored.contains("hidden"));
            assert_eq!(
                generator(&stored).unwrap().0.generate(59).to_string(),
                expected
            );
            let current = code(&stored).unwrap();
            let mask = redactions(&stored);
            assert!(mask.contains(&current) && mask.iter().any(|s| **s == seed));
        }
        let short = normalize("jbsw y3dp-ehpk 3pxp").unwrap();
        assert_eq!(code(&short).unwrap().len(), 6);
        assert_eq!(normalize("JBSWY3DPEHPK3PXP").unwrap(), short);
    }

    #[test]
    fn rejects_unsupported_setup_without_echoing_it() {
        for value in [
            "",
            "hello",
            "otpauth://hotp/test?secret=JBSWY3DPEHPK3PXP",
            "https://example.invalid/test?secret=JBSWY3DPEHPK3PXP",
            "otpauth://totp/a?secret=JBSWY3DPEHPK3PXP&SECRET=JBSWY3DPEHPK3PXP",
            "otpauth://totp/a?secret=JBSWY3DPEHPK3PXP&period=60",
            "otpauth://totp/a?secret=JBSWY3DPEHPK3PXP&algorithm=bad",
            "otpauth://totp/a?secret=JBSWY3DPEHPK3PXP&digits=5",
            "otpauth://totp/a?secret=JBSWY3DPEHPK3PXP1",
        ] {
            assert_eq!(normalize(value).unwrap_err(), INVALID);
        }
    }
}
