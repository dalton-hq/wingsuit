//! Anthropic credential discovery: `ANTHROPIC_API_KEY`, else `ANTHROPIC_AUTH_TOKEN`, else the
//! `ant` CLI's profile token (the SDKs' order).

use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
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

/// Real environment and real `ant` (found by [`locate_ant`]). Blocks for up to 10 s while `ant`
/// refreshes a token, so call it from `spawn_blocking` inside async code.
pub fn resolve() -> Option<Credential> {
    resolve_with(
        |k| std::env::var(k).ok(),
        |_, args| run_ant(locate_ant(), args),
    )
}

/// Where this Mac's `ant` is, if it has one. It only looks at files; nothing runs.
pub fn locate_ant() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    find_ant(
        std::env::var_os("PATH").as_deref(),
        home.as_deref(),
        is_executable_file,
    )
}

/// The first executable `ant` on `path`, else in the places it is installed that an app started
/// from Finder, the Dock or a login item does not have on its `PATH`: Homebrew's `bin` (Apple
/// silicon, then Intel) and `~/.local/bin`. Relative entries are skipped, so the working
/// directory never picks what runs.
pub fn find_ant<X>(path: Option<&OsStr>, home: Option<&Path>, is_executable: X) -> Option<PathBuf>
where
    X: Fn(&Path) -> bool,
{
    let on_path = path.into_iter().flat_map(std::env::split_paths);
    let installed = ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from);
    let users = home.map(|h| h.join(".local/bin"));
    on_path
        .chain(installed)
        .chain(users)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("ant"))
        .find(|ant| is_executable(ant))
}

fn is_executable_file(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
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
    present_with(|k| std::env::var(k).ok(), has_files)
}

/// Whether the only credential in sight is an `ant` profile, which takes `ant` to read
/// (**offline**, like [`present_offline`]).
pub fn needs_ant_offline() -> bool {
    needs_ant_with(|k| std::env::var(k).ok(), has_files)
}

fn has_files(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some())
}

/// [`present_offline`] with the environment and the profile-folder check passed in.
pub fn present_with<E, D>(env: E, has_profile_dir: D) -> bool
where
    E: Fn(&str) -> Option<String>,
    D: Fn(&Path) -> bool,
{
    env_credential(&env) || profile(&env, has_profile_dir)
}

/// [`needs_ant_offline`] with the environment and the profile-folder check passed in.
pub fn needs_ant_with<E, D>(env: E, has_profile_dir: D) -> bool
where
    E: Fn(&str) -> Option<String>,
    D: Fn(&Path) -> bool,
{
    !env_credential(&env) && profile(&env, has_profile_dir)
}

fn env_credential(env: &impl Fn(&str) -> Option<String>) -> bool {
    let set = |k: &str| env(k).is_some_and(|v| !v.trim().is_empty());
    set("ANTHROPIC_API_KEY") || set("ANTHROPIC_AUTH_TOKEN")
}

fn profile(env: &impl Fn(&str) -> Option<String>, has_profile_dir: impl Fn(&Path) -> bool) -> bool {
    let base = env("XDG_CONFIG_HOME")
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env("HOME")
                .filter(|v| !v.trim().is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        });
    base.is_some_and(|b| has_profile_dir(&b.join("anthropic")))
}

const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

/// Runs the `ant` at `ant`, if one was found, and returns its stdout when it succeeds.
fn run_ant(ant: Option<PathBuf>, args: &[&str]) -> Option<String> {
    let mut child = Command::new(ant?)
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
    use std::ffi::OsStr;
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
    fn only_a_profile_with_no_env_credential_needs_ant() {
        assert!(needs_ant_with(env(&[("HOME", "/h")]), |_| true));
        assert!(!needs_ant_with(env(&[("HOME", "/h")]), |_| false));
        for set in ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"] {
            let pairs = [("HOME", "/h"), (set, "x")];
            assert!(!needs_ant_with(env(&pairs), |_| true), "{set}");
        }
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

    /// The paths that count as an executable file, and nothing else.
    fn only(paths: &'static [&'static str]) -> impl Fn(&Path) -> bool {
        move |p| paths.iter().any(|x| Path::new(x) == p)
    }

    /// What a Mac app started from Finder, the Dock or a login item gets.
    const LAUNCHD_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

    fn find(path: &str, is_executable: impl Fn(&Path) -> bool) -> Option<PathBuf> {
        find_ant(Some(OsStr::new(path)), Some(Path::new("/h")), is_executable)
    }

    #[test]
    fn ant_on_path_wins() {
        let all = only(&[
            "/custom/bin/ant",
            "/opt/homebrew/bin/ant",
            "/usr/local/bin/ant",
            "/h/.local/bin/ant",
        ]);
        assert_eq!(
            find("/usr/bin:/custom/bin", all),
            Some(PathBuf::from("/custom/bin/ant"))
        );
    }

    #[test]
    fn ant_is_found_where_launchds_path_does_not_look() {
        for (there, want) in [
            (
                &["/opt/homebrew/bin/ant", "/usr/local/bin/ant"][..],
                "/opt/homebrew/bin/ant",
            ),
            (&["/usr/local/bin/ant"][..], "/usr/local/bin/ant"),
            (&["/h/.local/bin/ant"][..], "/h/.local/bin/ant"),
        ] {
            let got = find(LAUNCHD_PATH, only(there));
            assert_eq!(got, Some(PathBuf::from(want)), "{there:?}");
            // Also with no PATH at all.
            let got = find_ant(None, Some(Path::new("/h")), only(there));
            assert_eq!(got, Some(PathBuf::from(want)), "{there:?}");
        }
    }

    #[test]
    fn relative_path_and_home_entries_are_never_searched() {
        let asked = std::cell::RefCell::new(Vec::new());
        let got = find_ant(
            Some(OsStr::new(":.:bin:/usr/bin")),
            Some(Path::new("")),
            |p| {
                asked.borrow_mut().push(p.to_path_buf());
                false
            },
        );
        assert_eq!(got, None);
        assert_eq!(
            *asked.borrow(),
            [
                "/usr/bin/ant",
                "/opt/homebrew/bin/ant",
                "/usr/local/bin/ant"
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn no_ant_anywhere_gives_no_credential() {
        let found = find(LAUNCHD_PATH, |_| false);
        assert_eq!(found, None);
        let got = resolve_with(env(&[]), |_, args| run_ant(found.clone(), args));
        assert_eq!(got, None);
    }
}
