//! Words that may be a secret: a password, a key, a token, a card or a recovery phrase.

fn parts(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
}

/// Whether `value` names or holds something secret. Such words never reach a cloud model,
/// a new file or a file name.
pub(crate) fn confidential(value: &str) -> bool {
    crate::secrets::names_secret(value)
        || parts(value).any(|s| {
            matches!(
                s.to_ascii_lowercase().as_str(),
                "passcode"
                    | "passwords"
                    | "password"
                    | "pin"
                    | "token"
                    | "secret"
                    | "credential"
                    | "credentials"
                    | "apikey"
                    | "passphrase"
                    | "tokens"
                    | "secrets"
                    | "passcodes"
                    | "pins"
            )
        })
        || [
            "api key",
            "api_key",
            "api-key",
            "private key",
            "authorization: bearer",
            "recovery phrase",
            "credit card",
            "social security",
            "sk-ant-",
            "sk-proj-",
            "-----begin",
        ]
        .iter()
        .any(|word| value.to_lowercase().contains(word))
}

#[cfg(test)]
mod tests {
    use super::confidential;

    #[test]
    fn secrets_and_their_names_are_confidential() {
        for secret in [
            "my password is hunter2",
            "API key: abc",
            "sk-ant-123",
            "-----BEGIN PRIVATE KEY-----",
            "recovery phrase",
            "passwords.txt",
        ] {
            assert!(confidential(secret), "{secret}");
        }
        for plain in ["Buy eggs", "Q4 totals", "plan.txt"] {
            assert!(!confidential(plain), "{plain}");
        }
    }
}
