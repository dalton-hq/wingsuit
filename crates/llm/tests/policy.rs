use url::Url;
use wingsuit_llm::LlmError;
use wingsuit_llm::policy::check_url;

fn u(s: &str) -> Url {
    Url::parse(s).unwrap()
}

#[test]
fn local_only_blocks_anthropic() {
    let err = check_url(&u("https://api.anthropic.com/v1/messages"), true).unwrap_err();
    assert!(matches!(err, LlmError::Blocked(_)), "got {err:?}");
}

#[test]
fn local_only_allows_loopback() {
    for s in [
        "http://localhost:11434/api/chat",
        "http://LOCALHOST:11434/api/chat",
        "http://127.0.0.1:11434/api/chat",
        "http://127.8.9.10/api/chat",
        "http://[::1]:11434/api/chat",
        "https://localhost/v1/messages",
    ] {
        assert!(check_url(&u(s), true).is_ok(), "{s} should be allowed");
    }
}

#[test]
fn local_only_blocks_look_alikes_and_private_ranges() {
    for s in [
        "http://localhost.evil.com/",
        "http://127.0.0.1.evil.com/",
        "http://evil.com/@127.0.0.1",
        "http://user@evil.com:80/",
        "http://10.0.0.5:11434/",
        "http://192.168.1.2/",
        "http://0.0.0.0:11434/",
        "http://[::]:11434/",
        "http://[2001:db8::1]/",
        "http://128.0.0.1/",
    ] {
        let err = check_url(&u(s), true).expect_err(s);
        assert!(matches!(err, LlmError::Blocked(_)), "{s}: {err:?}");
    }
}

#[test]
fn cloud_allows_all_when_not_local() {
    for s in [
        "https://api.anthropic.com/v1/messages",
        "http://127.0.0.1:11434/",
        "http://10.0.0.5/",
    ] {
        assert!(check_url(&u(s), false).is_ok(), "{s}");
    }
}

#[test]
fn blocked_message_names_host_but_not_credentials_or_query() {
    let err = check_url(&u("https://user:secret@api.anthropic.com/v1?key=abc"), true).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("api.anthropic.com"), "{msg}");
    assert!(!msg.contains("secret") && !msg.contains("abc"), "{msg}");
}
