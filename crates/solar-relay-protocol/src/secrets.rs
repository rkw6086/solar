pub(super) mod signing {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use ed25519_dalek::SigningKey;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    use zeroize::Zeroizing;

    pub fn serialize<S: Serializer>(key: &SigningKey, serializer: S) -> Result<S::Ok, S::Error> {
        let key = Zeroizing::new(key.to_bytes());
        let encoded = Zeroizing::new(URL_SAFE_NO_PAD.encode(key.as_slice()));
        serializer.serialize_str(&encoded)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<SigningKey, D::Error> {
        let encoded = Zeroizing::new(String::deserialize(deserializer)?);
        let key = Zeroizing::new(
            crate::decode_fixed(&encoded).ok_or_else(|| D::Error::custom("Invalid signing key"))?,
        );
        Ok(SigningKey::from_bytes(&key))
    }
}

pub(super) mod encryption {
    use age::{pq::Identity, secrecy::ExposeSecret};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    use zeroize::Zeroizing;

    pub fn serialize<S: Serializer>(key: &Identity, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(key.to_string().expose_secret())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Identity, D::Error> {
        let encoded = Zeroizing::new(String::deserialize(deserializer)?);
        encoded
            .parse()
            .map_err(|_| D::Error::custom("Invalid decryption key"))
    }
}
