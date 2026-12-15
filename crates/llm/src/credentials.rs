//! Anthropic credential discovery: `ANTHROPIC_API_KEY`, else `ANTHROPIC_AUTH_TOKEN`, else the
//! `ant` CLI's profile token (the SDKs' order).

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

#[derive(Clone, PartialEq, Eq)]
pub enum Credential {
    /// Sent as `x-api-key`.
    ApiKey(String),
    /// Sent as `authorization: Bearer ...` (an `ant auth login` access token).
    Bearer(String),
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Credential::ApiKey(_) => f.write_str("Credential::ApiKey(<redacted>)"),
            Credential::Bearer(_) => f.write_str("Credential::Bearer(<redacted>)"),
        }
    }
}

/// Real environment and real `ant`. Blocks for up to 10 s while `ant` refreshes a token, so call
/// it from `spawn_blocking` inside async code.
pub fn resolve() -> Option<Credential> {
    resolve_with(|k| std::env::var(k).ok(), run_command)
}

/// `env` looks up an environment variable; `run` runs a program with arguments and returns its
/// stdout when it exits successfully (and `None` if it is missing or fails).
///
/// The order is the SDKs': an API key, then an auth token (sent as a bearer token), then the `ant`
/// profile. `ant` runs only when neither variable is set.
pub fn resolve_with<E, R>(env: E, run: R) -> Option<Credential>
where
    E: Fn(&str) -> Option<String>,
    R: Fn(&str, &[&str]) -> Option<String>,
{
    if let Some(key) = env("ANTHROPIC_API_KEY")
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
    {
        return Some(Credential::ApiKey(key));
    }
    if let Some(token) = env("ANTHROPIC_AUTH_TOKEN")
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
    {
        return Some(Credential::Bearer(token));
    }
    // Always `--access-token`: with no flags `ant` prints the whole credentials JSON.
    let out = run("ant", &["auth", "print-credentials", "--access-token"])?;
    let token = out.trim();
    (!token.is_empty()).then(|| Credential::Bearer(token.to_string()))
}

/// Whether credentials look present, **offline**: an `ANTHROPIC_API_KEY` or
/// `ANTHROPIC_AUTH_TOKEN` in the environment, or an `ant auth login` profile folder
/// (`$XDG_CONFIG_HOME/anthropic`, else `~/.config/anthropic`). It never runs `ant`, which can
/// refresh a token over the network, so it is safe before the user consents to the cloud.
/// A false "yes" only means the consent question is asked; consenting then runs [`resolve`].
pub fn present_offline() -> bool {
    present_with(
        |k| std::env::var(k).ok(),
        |p| std::fs::read_dir(p).is_ok_and(|mut d| d.next().is_some()),
    )
}

/// [`present_offline`] with the environment and the profile-folder check passed in.
pub fn present_with<E, D>(env: E, has_profile_dir: D) -> bool
where
    E: Fn(&str) -> Option<String>,
    D: Fn(&std::path::Path) -> bool,
{
    let set = |k: &str| env(k).is_some_and(|v| !v.trim().is_empty());
    if set("ANTHROPIC_API_KEY") || set("ANTHROPIC_AUTH_TOKEN") {
        return true;
    }
    let base = env("XDG_CONFIG_HOME")
        .filter(|v| !v.trim().is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            env("HOME")
                .filter(|v| !v.trim().is_empty())
                .map(|h| std::path::PathBuf::from(h).join(".config"))
        });
    base.is_some_and(|b| has_profile_dir(&b.join("anthropic")))
}

const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

fn run_command(program: &str, args: &[&str]) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        let _ = tx.send(s);
    });
    match rx.recv_timeout(COMMAND_TIMEOUT) {
        Ok(out) => child.wait().ok()?.success().then_some(out),
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| m.get(k).cloned()
    }

    #[test]
    fn auth_token_resolves_as_bearer_without_running_ant() {
        let never_run = |_: &str, _: &[&str]| -> Option<String> { panic!("ant must not run") };
        let got = resolve_with(env(&[("ANTHROPIC_AUTH_TOKEN", " tok ")]), never_run);
        assert!(matches!(got, Some(Credential::Bearer(t)) if t == "tok"));
        let both = resolve_with(
            env(&[("ANTHROPIC_API_KEY", "sk"), ("ANTHROPIC_AUTH_TOKEN", "tok")]),
            never_run,
        );
        assert!(matches!(both, Some(Credential::ApiKey(k)) if k == "sk"));
    }

    #[test]
    fn present_with_an_env_key_or_token() {
        assert!(present_with(env(&[("ANTHROPIC_API_KEY", "sk")]), |_| false));
        assert!(present_with(env(&[("ANTHROPIC_AUTH_TOKEN", "t")]), |_| {
            false
        }));
        assert!(!present_with(env(&[("ANTHROPIC_API_KEY", "  ")]), |_| {
            false
        }));
    }

    #[test]
    fn present_with_an_ant_profile_dir_and_never_runs_ant() {
        let want = PathBuf::from("/h/.config/anthropic");
        assert!(present_with(env(&[("HOME", "/h")]), |p: &Path| p == want));
        let xdg = PathBuf::from("/x/anthropic");
        assert!(present_with(
            env(&[("HOME", "/h"), ("XDG_CONFIG_HOME", "/x")]),
            |p: &Path| p == xdg
        ));
        assert!(!present_with(env(&[("HOME", "/h")]), |_| false));
        assert!(!present_with(env(&[]), |_| true), "no HOME, no profile dir");
    }
}
