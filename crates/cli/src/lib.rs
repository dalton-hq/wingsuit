//! The `wingsuit` command line: one enum variant per subcommand, each with its own handler.
//! `mcp` joins [`Cmd`] in a later task.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use serde_json::Value;
use tokio::sync::mpsc;
use wingsuit_core::config::{Config, ConfigError};
use wingsuit_core::convert;
use wingsuit_core::doctor::{self, DoctorReport};
use wingsuit_core::link::Inbound;
use wingsuit_core::runtime::{EarsChoice, RunOpts, Runtime};
use wingsuit_core::server::{ALREADY_RUNNING_EXIT, ServerError};
use wingsuit_core::{bench, eval, parent, paths, relay, sidecars, sources};
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{self as proto, TaskOverrides};
use wingsuit_trace::{metrics, report, sqlite};

/// How long `run` waits for the pilot to finish after headless input runs out.
const DRAIN: Duration = Duration::from_secs(120);

#[derive(Debug, Parser)]
#[command(
    name = "wingsuit",
    version,
    about = "Wingsuit: a voice pilot for macOS"
)]
pub struct Cli {
    #[command(subcommand)]
    pub cmd: Cmd,
}

#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Run the core: serve the shell, or run headless from files.
    ///
    /// Exits with status 3 when another core already serves the socket, and 1 on any other failure.
    Run(RunArgs),
    /// Do one request from text and print what each step did. With Wingsuit open it goes
    /// through the app, where you see it and can stop it; otherwise it runs headless and
    /// refuses risky steps.
    Do(DoArgs),
    /// Serve MCP on stdin and stdout, so other agents can drive Wingsuit with typed tasks.
    Mcp,
    /// Check that everything Wingsuit needs is installed, running and allowed. The
    /// permissions are Wingsuit.app's own, read from the running app.
    Doctor(DoctorArgs),
    /// Start, stop or check the model servers, or download the speech models.
    Models {
        #[command(subcommand)]
        cmd: ModelsCmd,
    },
    /// Read or change settings.
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
    },
    /// Latency traces.
    Traces {
        #[command(subcommand)]
        cmd: TracesCmd,
    },
    /// The latency bench: synthetic speech, bench runs and their reports.
    Bench {
        #[command(subcommand)]
        cmd: BenchCmd,
    },
    /// Score the models and the pilot against the data in evals/.
    Eval {
        #[command(subcommand)]
        cmd: EvalCmd,
    },
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// The shell socket (default: ~/Library/Application Support/Wingsuit/core.sock).
    #[arg(long, conflicts_with = "headless")]
    pub socket: Option<PathBuf>,
    /// No shell socket: input comes only from --audio and --transcript.
    #[arg(long)]
    pub headless: bool,
    /// 16 kHz mono PCM16 WAV to play as the microphone.
    #[arg(long)]
    pub audio: Option<PathBuf>,
    /// Transcript JSONL (as `Wingsuit --transcribe-file` prints it) to play as the shell's.
    #[arg(long)]
    pub transcript: Option<PathBuf>,
    /// Play the files at recording speed instead of as fast as possible.
    #[arg(long)]
    pub realtime: bool,
}

#[derive(Debug, Args)]
pub struct DoArgs {
    /// Bring the requested app or page into view. Requires Wingsuit.app.
    #[arg(long)]
    pub show: bool,
    /// What you would have said.
    pub text: String,
    /// Decide and show, but never act.
    #[arg(long)]
    pub dry_run: bool,
    /// One JSON object per step.
    #[arg(long)]
    pub json: bool,
    /// Give up after this many seconds.
    #[arg(long, default_value_t = 120)]
    pub timeout_s: u64,
}

#[derive(Debug, Args)]
pub struct DoctorArgs {
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum ModelsCmd {
    /// Start Kev (and Laya when the quick endpoint is on port 8081), then warm the picker up.
    Up,
    /// Stop them.
    Down,
    /// Are the picker, the quick server and Ollama answering?
    Status,
    /// Download the speech models (Silero VAD, Smart Turn).
    Fetch,
    /// Set up everything a local Wingsuit needs: Ollama and its models, Kev, the speech models.
    Install,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum ConfigCmd {
    /// Print the settings file's path.
    Path,
    /// Print one setting.
    Get { key: String },
    /// Change one setting. Numbers, booleans and lists are JSON; anything else is text.
    Set { key: String, value: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum TracesCmd {
    /// List the recorded runs.
    Runs,
    /// p50/p95 latencies for one run (the latest by default).
    Report {
        #[arg(long)]
        run: Option<String>,
        #[arg(long)]
        json: bool,
        /// Also write a self-contained HTML dashboard here.
        #[arg(long)]
        html: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum BenchCmd {
    /// Render the speech specs to 16 kHz WAVs with ground truth (`say -o` plays nothing).
    GenAudio {
        /// Default: evals/audio/specs.jsonl in the checkout.
        #[arg(long)]
        specs: Option<PathBuf>,
        /// Default: evals/audio/generated in the checkout.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Play the WAVs through the ears and type each text into the runtime (fake driver).
    Run {
        /// `apple` runs Wingsuit.app's file transcriber on every WAV.
        #[arg(long, value_enum, default_value_t = SttArg::None)]
        stt: SttArg,
        /// Decide with the configured picker (falls back to an instant fake when it is down).
        #[arg(long)]
        decide: bool,
        /// Play the audio at recording speed.
        #[arg(long)]
        realtime: bool,
        /// The WAVs and truth files. Default: evals/audio/generated in the checkout.
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// The latency table for a bench run, with the early cut-in rate.
    Report {
        #[arg(long, conflicts_with = "last")]
        run: Option<String>,
        /// The newest bench run (the default).
        #[arg(long)]
        last: bool,
        #[arg(long)]
        json: bool,
        /// Also write a self-contained HTML dashboard here.
        #[arg(long)]
        html: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum EvalCmd {
    /// The quick questions against each endpoint, side by side, and which to use.
    Quick {
        /// A /v1/systemone URL; repeat to compare. Default: models.quick_endpoint.
        #[arg(long = "endpoint")]
        endpoints: Vec<String>,
        /// Default: evals/quick/quick.jsonl in the checkout.
        #[arg(long)]
        data: Option<PathBuf>,
    },
    /// The span segmenter: exact span-sequence matches.
    Spans {
        /// Default: evals/spans/spans.jsonl in the checkout.
        #[arg(long)]
        data: Option<PathBuf>,
    },
    /// One pilot step per command in the real apps (decide only, unless --act).
    Commands {
        #[arg(long, value_enum, default_value_t = ModeArg::Text)]
        mode: ModeArg,
        /// Only this app (`mail`, `notes`, … or a bundle id).
        #[arg(long)]
        app: Option<String>,
        /// Perform each action, then restore.
        #[arg(long)]
        act: bool,
        /// Default: evals/commands/commands.jsonl in the checkout.
        #[arg(long)]
        data: Option<PathBuf>,
    },
    /// The multi-step tasks, end to end in the real apps.
    Tasks {
        /// Only this task id.
        #[arg(long)]
        task: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ModeArg {
    Text,
    Voice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum SttArg {
    Apple,
    None,
}

/// Runs a parsed command line.
pub async fn run(cli: Cli) -> Result<ExitCode> {
    match cli.cmd {
        Cmd::Run(a) => run_core(a).await,
        Cmd::Do(a) => do_text(a).await,
        Cmd::Mcp => wingsuit_core::mcp_server::serve_stdio(load_config()?)
            .await
            .map(|()| ExitCode::SUCCESS),
        Cmd::Doctor(a) => doctor_cmd(a).await,
        Cmd::Models { cmd } => models(cmd).await,
        Cmd::Config { cmd } => config(cmd),
        Cmd::Traces { cmd } => traces(cmd),
        Cmd::Bench { cmd } => bench_cmd(cmd).await,
        Cmd::Eval { cmd } => eval_cmd(cmd).await,
    }
}

fn load_config() -> Result<Config> {
    let path = paths::config_path();
    Config::load_or_default(&path).with_context(|| format!("reading {}", path.display()))
}

/// The exit status for a command that failed with `err`: [`ALREADY_RUNNING_EXIT`] (3) when another
/// core already serves the socket, 1 for everything else.
pub fn failure_status(err: &anyhow::Error) -> u8 {
    let busy = err.chain().any(|e| {
        matches!(
            e.downcast_ref::<ServerError>(),
            Some(ServerError::AlreadyRunning)
        )
    });
    if busy { ALREADY_RUNNING_EXIT } else { 1 }
}

fn exit(ok: bool) -> ExitCode {
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

// ---------------------------------------------------------------- run

async fn run_core(a: RunArgs) -> Result<ExitCode> {
    // Before anything slow: a shell that dies while the core starts is still noticed.
    let parent_gone = parent::gone(parent::alive_probe());
    let cfg = load_config()?;
    let socket = (!a.headless).then(|| a.socket.clone().unwrap_or_else(paths::socket_path));
    // Headless with only a transcript has no audio to hear: the finals end the turns.
    let ears = if a.headless && a.audio.is_none() {
        EarsChoice::Off
    } else {
        EarsChoice::Models
    };
    let rt = Runtime::start(
        cfg,
        RunOpts {
            socket,
            ears,
            ..RunOpts::default()
        },
    )
    .await?;

    let base = now_ns();
    let (audio_tx, mut audio_rx) = mpsc::channel(64);
    let (msg_tx, mut msg_rx) = mpsc::channel(64);
    let has_files = a.audio.is_some() || a.transcript.is_some();
    if let Some(wav) = &a.audio {
        let chunks = sources::read_wav_chunks(wav, base)?;
        tokio::spawn(sources::play_audio(chunks, a.realtime, audio_tx));
    } else {
        drop(audio_tx);
    }
    if let Some(jsonl) = &a.transcript {
        let lines = sources::read_transcript(jsonl)?;
        tokio::spawn(sources::play_transcript(lines, base, a.realtime, msg_tx));
    } else {
        drop(msg_tx);
    }

    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let (mut audio_done, mut msgs_done) = (false, false);
    tokio::pin!(parent_gone);
    loop {
        if has_files && a.headless && audio_done && msgs_done {
            rt.ears_settled().await;
            rt.pilot().idle(DRAIN).await;
            break;
        }
        tokio::select! {
            chunk = audio_rx.recv(), if !audio_done => match chunk {
                Some(c) => rt.push_shell(Inbound::Audio(c)).await,
                None => audio_done = true,
            },
            msg = msg_rx.recv(), if !msgs_done => match msg {
                Some(m) => rt.push_shell(Inbound::Msg(m)).await,
                None => msgs_done = true,
            },
            _ = tokio::signal::ctrl_c() => break,
            _ = term.recv() => break,
            // The shell (or terminal) that started this core is gone: leave as for SIGTERM.
            () = &mut parent_gone, if !a.headless => break,
        }
    }
    rt.shutdown().await;
    Ok(ExitCode::SUCCESS)
}

// ---------------------------------------------------------------- do

async fn do_text(a: DoArgs) -> Result<ExitCode> {
    let cfg = load_config()?;
    // The same rule as `wingsuit mcp`: through the app while it runs, so the user sees the
    // task and can stop it; otherwise headless, where risky steps are refused. The dry run
    // travels with the text, and only this task's outcomes come back.
    let overrides = TaskOverrides {
        dry_run: Some(a.dry_run),
        show: a.show && !a.dry_run,
    };
    let report = relay::do_text(
        Some(&paths::socket_path()),
        &a.text,
        overrides,
        Duration::from_secs(a.timeout_s),
        cfg,
        RunOpts {
            ears: EarsChoice::Off,
            ..RunOpts::default()
        },
    )
    .await?;

    let outcomes = &report.outcomes;
    for line in outcomes {
        if a.json {
            println!("{}", convert::wire_json_line(line));
        } else {
            println!("{}", human_line(line));
        }
    }
    if !report.finished {
        match &report.error {
            Some(why) => eprintln!("wingsuit: {why}"),
            None => eprintln!("wingsuit: gave up after {} s", a.timeout_s),
        }
        return Ok(ExitCode::from(2));
    }
    Ok(exit(
        !outcomes.is_empty() && outcomes.iter().all(convert::wire_outcome_ok),
    ))
}

/// "done      click reply: click Reply". An answer follows on its own line.
fn human_line(line: &proto::OutcomeLine) -> String {
    let what = match (&line.action, &line.label, &line.reason) {
        (Some(action), Some(label), _) => format!(": {action} {label}"),
        (_, _, Some(reason)) => format!(": {reason}"),
        _ => String::new(),
    };
    let head = format!("{:<10}{}{what}", line.outcome, line.task);
    match &line.answer {
        Some(answer) => format!("{head}\n{answer}"),
        None => head,
    }
}

// ---------------------------------------------------------------- doctor, models

async fn doctor_cmd(a: DoctorArgs) -> Result<ExitCode> {
    let cfg = load_config()?;
    // Run from a terminal, a cua-driver of our own would check the terminal's grants: the
    // running app's core reports Wingsuit.app's own.
    let report = doctor::run_cli(&cfg, &paths::socket_path()).await;
    if a.json {
        println!("{}", serde_json::to_string_pretty(&report.to_json())?);
    } else {
        print!("{}", report.render());
    }
    Ok(exit(report.ok()))
}

async fn models(cmd: ModelsCmd) -> Result<ExitCode> {
    let cfg = load_config()?;
    match cmd {
        ModelsCmd::Up => {
            for line in sidecars::up(&cfg).await? {
                println!("{line}");
            }
        }
        ModelsCmd::Down => {
            for line in sidecars::down(&cfg).await? {
                println!("{line}");
            }
        }
        ModelsCmd::Status => {
            let mut report = DoctorReport {
                checks: sidecars::status(&cfg).await,
            };
            report.name_the_cli();
            print!("{}", report.render());
            return Ok(exit(report.ok()));
        }
        ModelsCmd::Fetch => sidecars::fetch().await?,
        ModelsCmd::Install => sidecars::install_local(&[]).await?,
    }
    Ok(ExitCode::SUCCESS)
}

// ---------------------------------------------------------------- config

fn config(cmd: ConfigCmd) -> Result<ExitCode> {
    let path = paths::config_path();
    match cmd {
        ConfigCmd::Path => println!("{}", path.display()),
        ConfigCmd::Get { key } => {
            let cfg = load_config()?;
            let value = cfg
                .get_key(&key)
                .ok_or_else(|| ConfigError::UnknownKey(key.clone()))?;
            println!("{}", show(&value));
        }
        ConfigCmd::Set { key, value } => {
            let mut cfg = load_config()?;
            set_from_text(&mut cfg, &key, &value)?;
            cfg.save(&path)
                .with_context(|| format!("writing {}", path.display()))?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// JSON when `raw` parses as JSON and the setting takes that type; text otherwise.
fn set_from_text(cfg: &mut Config, key: &str, raw: &str) -> Result<(), ConfigError> {
    match serde_json::from_str::<Value>(raw) {
        Ok(v) if !v.is_string() => match cfg.set_key(key, v) {
            Err(ConfigError::WrongType {
                expected: "string", ..
            }) => cfg.set_key(key, Value::String(raw.to_string())),
            other => other,
        },
        Ok(v) => cfg.set_key(key, v),
        Err(_) => cfg.set_key(key, Value::String(raw.to_string())),
    }
}

/// Text bare, everything else as JSON.
fn show(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------- traces

fn traces(cmd: TracesCmd) -> Result<ExitCode> {
    let db = paths::traces_db();
    if !db.is_file() {
        bail!("no traces yet ({} does not exist)", db.display());
    }
    match cmd {
        TracesCmd::Runs => {
            for (run, n) in sqlite::runs(&db)? {
                println!("{run}\t{n} spans");
            }
        }
        TracesCmd::Report { run, json, html } => {
            let run = match run {
                Some(r) => r,
                None => sqlite::runs(&db)?
                    .pop()
                    .map(|(r, _)| r)
                    .context("no runs recorded yet")?,
            };
            let spans = sqlite::load(&db, Some(&run))?;
            if spans.is_empty() {
                bail!("no spans for run {run}");
            }
            let rows = metrics::compute(&spans);
            if json {
                println!("{}", serde_json::to_string_pretty(&report::to_json(&rows))?);
            } else {
                println!("{}", report::table(&rows));
            }
            if let Some(out) = html {
                write_html(&out, &run, &rows)?;
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn write_html(out: &Path, run: &str, rows: &[metrics::MetricRow]) -> Result<()> {
    write_page(
        out,
        &report::dashboard_html("Wingsuit latency", rows, &format!("run {run}")),
    )
}

fn write_page(out: &Path, page: &str) -> Result<()> {
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(out, page).with_context(|| format!("writing {}", out.display()))?;
    eprintln!("wrote {}", out.display());
    Ok(())
}

// ---------------------------------------------------------------- bench

/// The checkout holding `evals/`, without `..` in it.
fn checkout() -> PathBuf {
    let root = sidecars::repo_root();
    root.canonicalize().unwrap_or(root)
}

async fn bench_cmd(cmd: BenchCmd) -> Result<ExitCode> {
    let root = checkout();
    let generated = || root.join("evals/audio/generated");
    match cmd {
        BenchCmd::GenAudio { specs, out } => {
            let specs = specs.unwrap_or_else(|| root.join("evals/audio/specs.jsonl"));
            let out = out.unwrap_or_else(generated);
            let truths = bench::gen_audio(&specs, &out)?;
            println!("wrote {} WAVs to {}", truths.len(), out.display());
        }
        BenchCmd::Run {
            stt,
            decide,
            realtime,
            dir,
        } => {
            if !bench::run::speech_models_present() {
                bail!("{}", wingsuit_core::runtime::SPEECH_MODELS_MISSING);
            }
            let mut decide = decide;
            if decide {
                let cfg = load_config()?;
                let check = doctor::picker_check(&cfg).await;
                if !check.ok {
                    eprintln!(
                        "the picker is not answering ({}); deciding with the instant fake",
                        check.detail
                    );
                    decide = false;
                }
            }
            let run = bench::bench_run(bench::BenchOpts {
                dir: dir.unwrap_or_else(generated),
                stt: match stt {
                    SttArg::Apple => bench::SttChoice::AppleFile,
                    SttArg::None => bench::SttChoice::None,
                },
                realtime,
                decide,
                ears: EarsChoice::Models,
                transcriber: None,
            })
            .await?;
            println!("{run}");
            let spans = sqlite::load(&paths::traces_db(), Some(&run))?;
            print!("{}", bench::bench_report(&spans).table());
        }
        BenchCmd::Report {
            run, json, html, ..
        } => {
            let db = paths::traces_db();
            if !db.is_file() {
                bail!("no traces yet ({} does not exist)", db.display());
            }
            let run = match run {
                Some(r) => r,
                None => bench::run::latest_bench_run(&sqlite::runs(&db)?)
                    .context("no bench runs yet; run wingsuit bench run")?,
            };
            let spans = sqlite::load(&db, Some(&run))?;
            if spans.is_empty() {
                bail!("no spans for run {run}");
            }
            let report = bench::bench_report(&spans);
            if json {
                println!("{}", serde_json::to_string_pretty(&report.to_json())?);
            } else {
                println!("run {run}");
                print!("{}", report.table());
            }
            if let Some(out) = html {
                write_page(
                    &out,
                    &report.dashboard_html("Wingsuit latency", &format!("run {run}")),
                )?;
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

// ---------------------------------------------------------------- eval

async fn eval_cmd(cmd: EvalCmd) -> Result<ExitCode> {
    let root = checkout();
    let evals = root.join("evals");
    let results = evals.join("results");
    let run = format!("run-{}", now_ns());
    match cmd {
        EvalCmd::Quick { endpoints, data } => {
            let cfg = load_config()?;
            let data = eval::quick::load(&data.unwrap_or_else(|| evals.join("quick/quick.jsonl")))?;
            let m = &cfg.models;
            let endpoints = if endpoints.is_empty() {
                vec![m.quick_endpoint.clone()]
            } else {
                endpoints
            };
            let mut reports = Vec::new();
            for url in &endpoints {
                let model = if *url == m.picker_endpoint {
                    &m.picker_model
                } else {
                    &m.quick_model
                };
                let decider = eval::http_decider(&cfg, "quick", url, model)?;
                eprintln!("asking {url} ({} rows)", data.len());
                reports.push(eval::quick::run(decider.as_ref(), url, &data).await);
            }
            print!("{}", eval::quick::render_table(&reports));
            let path = eval::quick::write_report(&results, &run, &reports)?;
            eprintln!("wrote {}", path.display());
            match eval::quick::recommend(&reports) {
                Some(line) => println!("{line}"),
                None => println!("recommend: none (no endpoint answered)"),
            }
        }
        EvalCmd::Spans { data } => {
            let rows = eval::spans::load(&data.unwrap_or_else(|| evals.join("spans/spans.jsonl")))?;
            let report = eval::spans::run(&rows);
            for f in &report.failures {
                println!("miss  {}", f.text);
            }
            println!(
                "spans exact {}/{} ({:.1}%)",
                report.exact.correct,
                report.exact.n,
                report.exact.pct()
            );
            let path = eval::write_results(&results, "spans", &run, &report)?;
            eprintln!("wrote {}", path.display());
        }
        EvalCmd::Commands {
            mode,
            app,
            act,
            data,
        } => {
            let cfg = load_config()?;
            let rows = eval::commands::load(
                &data.unwrap_or_else(|| evals.join("commands/commands.jsonl")),
            )?;
            let env = eval::EvalEnv {
                evals_dir: evals.clone(),
                mail_test_address: cfg.evals.mail_test_address.clone(),
            };
            let mode = match mode {
                ModeArg::Text => eval::commands::InputMode::Text,
                ModeArg::Voice => eval::commands::InputMode::Voice,
            };
            let report = eval::commands::run_live(&cfg, mode, app, act, env, &rows).await?;
            for r in report.results.iter().filter(|r| !r.correct) {
                println!(
                    "miss  {:<14} {}: {}",
                    r.id,
                    r.utterance,
                    r.reason.as_deref().unwrap_or("")
                );
            }
            for s in &report.skipped {
                println!("skip  {:<14} {}", s.id, s.reason);
            }
            print!("{}", eval::commands::render_table(&report));
            let path = eval::write_results(&results, "commands", &run, &report)?;
            eprintln!("wrote {}", path.display());
        }
        EvalCmd::Tasks { task } => {
            let cfg = load_config()?;
            let defs = eval::tasks::load_dir(&evals.join("tasks"))?;
            let opts = eval::tasks::TasksOpts {
                env: eval::EvalEnv {
                    evals_dir: evals.clone(),
                    mail_test_address: cfg.evals.mail_test_address.clone(),
                },
                only: task,
            };
            let report = eval::tasks::run_live(cfg, &opts, &defs).await?;
            print!("{}", eval::tasks::render_table(&report));
            let path = eval::write_results(&results, "tasks", &run, &report)?;
            eprintln!("wrote {}", path.display());
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wingsuit_core::convert::OutcomeLine;
    use wingsuit_pilot::step::StepOutcome;
    use wingsuit_proto::screen::ActionKind;

    #[test]
    fn a_core_that_finds_another_running_exits_3() {
        assert_eq!(ALREADY_RUNNING_EXIT, 3);
        // As `Runtime::start` returns it: the server error under a context line.
        let busy: Result<(), ServerError> = Err(ServerError::AlreadyRunning);
        let err = busy.context("serving /tmp/core.sock").unwrap_err();
        assert_eq!(failure_status(&err), 3);
        assert_eq!(
            failure_status(&anyhow::Error::new(ServerError::AlreadyRunning)),
            3
        );
        // Every other failure keeps status 1.
        let long: Result<(), ServerError> = Err(ServerError::PathTooLong { len: 200 });
        assert_eq!(failure_status(&long.context("serving").unwrap_err()), 1);
        assert_eq!(failure_status(&anyhow::anyhow!("config: bad value")), 1);
    }

    #[test]
    fn set_from_text_reads_json_then_text() {
        let mut cfg = Config::default();
        set_from_text(&mut cfg, "safety.countdown_ms", "2000").unwrap();
        assert_eq!(cfg.safety.countdown_ms, 2000);
        set_from_text(&mut cfg, "safety.blackout", r#"["com.x"]"#).unwrap();
        assert_eq!(cfg.safety.blackout, ["com.x"]);
        set_from_text(&mut cfg, "instructions.custom", "true").unwrap();
        assert_eq!(cfg.instructions.custom, "true");
        set_from_text(&mut cfg, "instructions.custom", "\"quoted\"").unwrap();
        assert_eq!(cfg.instructions.custom, "quoted");
        assert!(set_from_text(&mut cfg, "safety.countdown_ms", "soon").is_err());
    }

    #[test]
    fn human_lines() {
        let line = |task: &str, out: &StepOutcome| human_line(&OutcomeLine::new(task, out).into());
        let done = StepOutcome::Done {
            action: ActionKind::Click,
            label: "Reply".into(),
            n: 1,
            changed: true,
        };
        assert_eq!(
            line("click reply", &done),
            "done      click reply: click Reply"
        );
        assert_eq!(
            line("x", &StepOutcome::Failed("no Reply".into())),
            "failed    x: no Reply"
        );
        assert_eq!(line("x", &StepOutcome::Cancelled), "cancelled x");
        // An answer is its own line, as said, under the request.
        assert_eq!(
            line(
                "what is 1299 times 3",
                &StepOutcome::Answered {
                    text: "1299 × 3 is 3,897".into()
                }
            ),
            "answered  what is 1299 times 3\n1299 × 3 is 3,897"
        );
    }
}
