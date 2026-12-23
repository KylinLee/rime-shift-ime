use std::error::Error;
use std::path::{Path, PathBuf};

use intent_core::config::Params;
use rime_core::{ContextView, Engine, EngineConfig, KeyEvent, Modifiers, Session};

#[cfg(debug_assertions)]
mod annotate;
#[cfg(debug_assertions)]
mod eval;
#[cfg(debug_assertions)]
mod replay;
#[cfg(debug_assertions)]
mod trace_io;
#[cfg(debug_assertions)]
mod tune;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut shared_data_dir = default_shared_data_dir();
    let mut user_data_dir = default_user_data_dir();
    let mut key_sequence: Option<String> = None;
    let mut deploy = false;
    let mut config_path: Option<PathBuf> = None;
    #[cfg(debug_assertions)]
    let mut replay_path: Option<PathBuf> = None;
    #[cfg(debug_assertions)]
    let mut replay_speed: f64 = 0.0;
    #[cfg(debug_assertions)]
    let mut replay_intent = false;
    #[cfg(debug_assertions)]
    let mut eval_path: Option<PathBuf> = None;
    #[cfg(debug_assertions)]
    let mut tune_path: Option<PathBuf> = None;
    #[cfg(debug_assertions)]
    let mut out_dir: PathBuf = PathBuf::from("out");
    #[cfg(debug_assertions)]
    let mut out_explicit = false;
    #[cfg(debug_assertions)]
    let mut annotate_path: Option<PathBuf> = None;
    #[cfg(debug_assertions)]
    let mut lambda: f64 = 20.0;
    #[cfg(debug_assertions)]
    let mut strict = false;

    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--shared-data" => {
                shared_data_dir = PathBuf::from(arguments.next().ok_or("missing value for --shared-data")?);
            }
            "--user-data" => {
                user_data_dir = PathBuf::from(arguments.next().ok_or("missing value for --user-data")?);
            }
            "--keys" => {
                key_sequence = Some(arguments.next().ok_or("missing value for --keys")?);
            }
            "--deploy" => {
                deploy = true;
            }
            "--config" => {
                config_path = Some(PathBuf::from(arguments.next().ok_or("missing value for --config")?));
            }
            #[cfg(debug_assertions)]
            "--replay" => {
                replay_path = Some(PathBuf::from(arguments.next().ok_or("missing value for --replay")?));
            }
            #[cfg(debug_assertions)]
            "--eval" => {
                eval_path = Some(PathBuf::from(arguments.next().ok_or("missing value for --eval")?));
            }
            #[cfg(debug_assertions)]
            "--tune" => {
                tune_path = Some(PathBuf::from(arguments.next().ok_or("missing value for --tune")?));
            }
            #[cfg(debug_assertions)]
            "--annotate" => {
                annotate_path = Some(PathBuf::from(arguments.next().ok_or("missing value for --annotate")?));
            }
            #[cfg(debug_assertions)]
            "--out" => {
                out_dir = PathBuf::from(arguments.next().ok_or("missing value for --out")?);
                out_explicit = true;
            }
            #[cfg(debug_assertions)]
            "--lambda" => {
                let value = arguments.next().ok_or("missing value for --lambda")?;
                lambda = value
                    .parse::<f64>()
                    .map_err(|_| format!("invalid --lambda value: {value}"))?;
                if !lambda.is_finite() || lambda < 0.0 {
                    return Err("--lambda must be a finite non-negative number".into());
                }
            }
            #[cfg(debug_assertions)]
            "--strict" => {
                strict = true;
            }
            #[cfg(debug_assertions)]
            "--speed" => {
                let value = arguments.next().ok_or("missing value for --speed")?;
                replay_speed = value
                    .parse::<f64>()
                    .map_err(|_| format!("invalid --speed value: {value}"))?;
                if !replay_speed.is_finite() || replay_speed < 0.0 {
                    return Err("--speed must be a finite non-negative number".into());
                }
            }
            #[cfg(debug_assertions)]
            "--intent" => {
                replay_intent = true;
            }
            "--help" | "-h" => {
                #[cfg(debug_assertions)]
                println!(
                    "usage: rime-shift-ime-cli [--shared-data DIR] [--user-data DIR] [--deploy] [--config FILE] [--keys TEXT] [--replay TRACE] [--intent] [--speed N] [--eval PATH] [--tune PATH] [--annotate TRACE] [--out PATH] [--lambda N] [--strict]"
                );
                #[cfg(not(debug_assertions))]
                println!(
                    "usage: rime-shift-ime-cli [--shared-data DIR] [--user-data DIR] [--deploy] [--config FILE] [--keys TEXT]"
                );
                return Ok(());
            }
            other => return Err(format!("unknown argument: {other}").into()),
        }
    }

    #[cfg(debug_assertions)]
    if eval_path.is_some() && tune_path.is_some() {
        return Err("--eval and --tune are mutually exclusive".into());
    }

    #[cfg(debug_assertions)]
    if let Some(annotate_path) = annotate_path {
        if eval_path.is_some() || tune_path.is_some() || replay_path.is_some() {
            return Err("--annotate cannot be combined with --eval, --tune or --replay".into());
        }
        if !out_explicit {
            return Err("--annotate requires --out FILE".into());
        }
        return annotate::run(&annotate_path, &out_dir);
    }

    #[cfg(debug_assertions)]
    let params = load_params(config_path.as_deref())?;
    #[cfg(not(debug_assertions))]
    let _params = load_params(config_path.as_deref())?;

    #[cfg(debug_assertions)]
    if let Some(eval_path) = eval_path {
        let samples = eval::load_samples(&eval_path)?;
        let evaluation = eval::evaluate(&samples, &params.intent_config());
        eval::print_report(&evaluation);
        if strict && !evaluation.mismatches.is_empty() {
            return Err(format!(
                "strict evaluation failed: {} labeled mismatch(es)",
                evaluation.mismatches.len()
            )
            .into());
        }
        return Ok(());
    }

    #[cfg(debug_assertions)]
    if let Some(tune_path) = tune_path {
        let samples = eval::load_samples(&tune_path)?;
        let result = tune::tune(
            &samples,
            &params,
            tune::TuningOptions {
                lambda,
                ..tune::TuningOptions::default()
            },
        );
        let report = tune::render_report(&result);
        println!("{report}");
        std::fs::create_dir_all(&out_dir)?;
        let params_path = out_dir.join("params.yaml");
        let report_path = out_dir.join("report.md");
        std::fs::write(&params_path, result.best.to_tunable_yaml()?)?;
        std::fs::write(&report_path, &report)?;
        println!("wrote {}", params_path.display());
        println!("wrote {}", report_path.display());
        return Ok(());
    }

    println!("shared data: {}", shared_data_dir.display());
    println!("user data:   {}", user_data_dir.display());
    println!("initializing librime...");

    let engine = Engine::initialize(EngineConfig {
        shared_data_dir,
        user_data_dir,
        distribution_name: "rime-shift-ime".to_owned(),
        distribution_code_name: "rime-shift-ime".to_owned(),
        distribution_version: env!("CARGO_PKG_VERSION").to_owned(),
        app_name: "rime.shift-ime.cli".to_owned(),
        min_log_level: 1,
        start_maintenance: true,
    })?;
    if deploy {
        println!("deploying Rime workspace...");
        engine.deploy()?;
        println!("deployment completed");
    }
    #[cfg(debug_assertions)]
    if let Some(replay_path) = replay_path {
        return replay::run(&engine, &replay_path, replay_speed, replay_intent, &params);
    }

    let mut session = engine.create_session()?;
    session.set_ascii_mode(false);

    let Some(key_sequence) = key_sequence else {
        return run_self_test(&mut session);
    };

    process_text(&mut session, &key_sequence)?;
    print_context(&session.context()?);
    if let Some(commit) = session.take_commit()? {
        println!("commit: {commit}");
    }
    Ok(())
}

fn load_params(path: Option<&Path>) -> Result<Params, Box<dyn Error>> {
    if let Some(path) = path {
        return Ok(Params::load(path)?);
    }
    Ok(Params::load_from_env()?.unwrap_or_default())
}

fn run_self_test(session: &mut Session) -> Result<(), Box<dyn Error>> {
    println!("self-test: Chinese mode, sequence \"nihao\"");
    process_text(session, "nihao")?;
    let context = session.context()?;
    print_context(&context);
    let preedit_without_spaces: String = context
        .preedit
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    if !preedit_without_spaces.contains("nihao") {
        return Err("preedit does not contain nihao".into());
    }
    if !context.candidates.iter().any(|candidate| candidate.contains("你好")) {
        return Err("candidates do not contain 你好".into());
    }

    session.process_key(KeyEvent::new(0x20, Modifiers::default()))?;
    let commit = session.take_commit()?;
    println!("commit after space: {:?}", commit);
    if commit.as_deref() != Some("你好") {
        return Err("space did not commit 你好".into());
    }

    println!("self-test: English mode passthrough");
    session.set_ascii_mode(true);
    if !session.is_ascii_mode() {
        return Err("ascii_mode was not enabled".into());
    }
    for character in "hello".chars() {
        let event = key_event_for_char(character).ok_or("unsupported test character")?;
        let _ = session.process_key(event)?;
        if let Some(commit) = session.take_commit()? {
            println!("commit in English mode: {commit}");
        }
    }
    session.set_ascii_mode(false);

    println!("self-test passed");
    Ok(())
}

fn process_text(session: &mut Session, text: &str) -> Result<(), Box<dyn Error>> {
    for character in text.chars() {
        let event = key_event_for_char(character).ok_or_else(|| format!("unsupported character: {character:?}"))?;
        let outcome = session.process_key(event)?;
        println!("key {character:?} -> {outcome:?}");
        if let Some(commit) = session.take_commit()? {
            println!("commit: {commit}");
        }
    }
    Ok(())
}

fn key_event_for_char(character: char) -> Option<KeyEvent> {
    let modifiers = Modifiers {
        shift: character.is_ascii_uppercase(),
        ..Modifiers::default()
    };
    let lower = character.to_ascii_lowercase();
    let keysym = match lower {
        'a'..='z' => 0x61 + (lower as u32 - 'a' as u32),
        '0'..='9' => 0x30 + (lower as u32 - '0' as u32),
        ' ' => 0x20,
        ',' => 0x2C,
        '.' => 0x2E,
        ';' => 0x3B,
        '\'' => 0x27,
        '-' => 0x2D,
        '=' => 0x3D,
        '/' => 0x2F,
        '\\' => 0x5C,
        '[' => 0x5B,
        ']' => 0x5D,
        '`' => 0x60,
        _ => return None,
    };
    Some(KeyEvent::new(keysym, modifiers))
}

fn print_context(context: &ContextView) {
    println!(
        "context: preedit={:?} caret={} page={} is_last_page={} highlighted={}",
        context.preedit, context.caret, context.page_no, context.is_last_page, context.highlighted
    );
    for (index, candidate) in context.candidates.iter().enumerate() {
        println!("  {index}: {candidate}");
    }
}

fn default_shared_data_dir() -> PathBuf {
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let packaged = workspace_root.join("dist").join("rime-data");
    if packaged.is_dir() {
        return packaged;
    }
    let assets = workspace_root.join("assets").join("rime-data");
    if assets.is_dir() {
        return assets;
    }
    workspace_root.join("third_party").join("rime-data")
}

fn default_user_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("rime-shift-ime")
        .join("m1-cli")
}
