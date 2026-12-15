//! Anthropic credential discovery: `ANTHROPIC_API_KEY`, else the `ant` CLI's profile token.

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
/// With both an API key and a profile, the key wins (the API does the same), and `ant` is not run.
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
    // Always `--access-token`: with no flags `ant` prints the whole credentials JSON.
    let out = run("ant", &["auth", "print-credentials", "--access-token"])?;
    let token = out.trim();
    (!token.is_empty()).then(|| Credential::Bearer(token.to_string()))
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
