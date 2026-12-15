//! Tasks 33 and 34: `wingsuit bench` and `wingsuit eval` parse. In process only: nothing here
//! runs the bench, an eval, `say` or the driver.

use std::path::Path;

use clap::Parser;
use wingsuit::{BenchCmd, Cli, Cmd, SttArg};

fn parse(args: &[&str]) -> Cli {
    let mut argv = vec!["wingsuit"];
    argv.extend_from_slice(args);
    Cli::try_parse_from(argv).unwrap_or_else(|e| panic!("{args:?}: {e}"))
}

fn bench(args: &[&str]) -> BenchCmd {
    let mut argv = vec!["bench"];
    argv.extend_from_slice(args);
    match parse(&argv).cmd {
        Cmd::Bench { cmd } => cmd,
        other => panic!("{other:?}"),
    }
}

#[test]
fn bench_subcommands_parse() {
    match bench(&["gen-audio", "--specs", "s.jsonl", "--out", "o"]) {
        BenchCmd::GenAudio { specs, out } => {
            assert_eq!(specs.as_deref(), Some(Path::new("s.jsonl")));
            assert_eq!(out.as_deref(), Some(Path::new("o")));
        }
        other => panic!("{other:?}"),
    }
    match bench(&["gen-audio"]) {
        BenchCmd::GenAudio { specs, out } => assert!(specs.is_none() && out.is_none()),
        other => panic!("{other:?}"),
    }
    match bench(&["run", "--stt", "apple", "--decide", "--realtime"]) {
        BenchCmd::Run {
            stt,
            decide,
            realtime,
            dir,
        } => {
            assert_eq!(stt, SttArg::Apple);
            assert!(decide && realtime && dir.is_none());
        }
        other => panic!("{other:?}"),
    }
    match bench(&["run"]) {
        BenchCmd::Run {
            stt,
            decide,
            realtime,
            ..
        } => assert!(stt == SttArg::None && !decide && !realtime),
        other => panic!("{other:?}"),
    }
    match bench(&["report", "--last", "--json", "--html", "build/latency.html"]) {
        BenchCmd::Report {
            run,
            last,
            json,
            html,
        } => {
            assert!(run.is_none() && last && json);
            assert_eq!(html.as_deref(), Some(Path::new("build/latency.html")));
        }
        other => panic!("{other:?}"),
    }
    match bench(&["report", "--run", "bench-1"]) {
        BenchCmd::Report { run, last, .. } => {
            assert_eq!(run.as_deref(), Some("bench-1"));
            assert!(!last);
        }
        other => panic!("{other:?}"),
    }
    let both = Cli::try_parse_from(["wingsuit", "bench", "report", "--run", "x", "--last"]);
    assert!(both.is_err(), "--run and --last conflict");
    let bad = Cli::try_parse_from(["wingsuit", "bench", "run", "--stt", "whisper"]);
    assert!(bad.is_err());
}
