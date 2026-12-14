//! Cross-platform native application entrypoint for `open-mahoyo`.

mod app;
mod gui;
mod input;
mod inspect;
mod state;
mod storage;

use clap::{ArgGroup, Parser};
use mahoyo_assets::SteamAssetSource;
use mahoyo_core::Language;
use std::path::PathBuf;
use std::process::ExitCode;
use tracing::error;
use tracing_subscriber::EnvFilter;

/// Native cross-platform Rust engine for Steam *Witch on the Holy Night* (1.1, App ID 2052410).
#[derive(Debug, Parser)]
#[command(name = "open-mahoyo", version, about)]
#[command(group(ArgGroup::new("mode").required(false).args(["demo", "inspect", "game"])))]
struct Cli {
    /// Play the built-in synthetic demo script.
    #[arg(long)]
    demo: bool,

    /// Inspect a Steam 1.1 game directory and exit (no window).
    #[arg(long, value_name = "GAME_DIR")]
    inspect: Option<PathBuf>,

    /// Run the real game directly from a Steam 1.1 game directory (skips the launcher).
    #[arg(long, value_name = "GAME_DIR")]
    game: Option<PathBuf>,

    /// Starting `.chs` script name for `--game` (e.g. `1_0.chs`, `1_2.chs`, `start_script.chs`).
    #[arg(long, value_name = "SCRIPT", requires = "game")]
    script: Option<String>,

    /// Launcher UI style override: title | desktop.
    #[arg(long, value_parser = parse_style)]
    style: Option<state::LauncherStyle>,

    /// Text language override: zh-Hans | zh-Hant | ja | en.
    #[arg(long, value_parser = input::parse_language)]
    lang: Option<Language>,

    /// Emit the `--inspect` report as JSON.
    #[arg(long, conflicts_with_all = ["demo", "game"])]
    json: bool,

    /// Render N frames (auto-advancing the script) then exit; for automated smoke tests.
    #[arg(long, value_name = "N")]
    smoke_frames: Option<u64>,

    /// Start in fullscreen.
    #[arg(long)]
    fullscreen: bool,

    /// Disable audio output.
    #[arg(long)]
    mute: bool,

    /// Resume from the automatic exit save (`game-auto.sav`) when using `--game`.
    #[arg(long = "continue", requires = "game")]
    resume: bool,
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,wgpu_core=warn,wgpu_hal=warn,naga=warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();
}

fn run_inspect(dir: PathBuf, json: bool) -> Result<(), String> {
    let source =
        SteamAssetSource::open(&dir).map_err(|e| format!("cannot open {}: {e}", dir.display()))?;
    let report = source.inspect();
    if json {
        let out = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
        println!("{out}");
    } else {
        print!("{}", inspect::format_report(&report));
    }
    Ok(())
}

fn run(cli: Cli) -> Result<(), String> {
    if let Some(dir) = cli.inspect {
        return run_inspect(dir, cli.json);
    }
    let mode = if let Some(dir) = cli.game {
        app::LaunchMode::Game {
            dir,
            script: cli.script,
            resume: cli.resume,
        }
    } else if cli.demo {
        app::LaunchMode::Demo
    } else {
        app::LaunchMode::Launcher
    };
    let opts = app::RunOptions {
        lang_override: cli.lang,
        style_override: cli.style,
        smoke_frames: cli.smoke_frames,
        fullscreen: cli.fullscreen,
        mute: cli.mute,
    };
    app::run(mode, opts)
}

fn parse_style(s: &str) -> Result<state::LauncherStyle, String> {
    match s.to_ascii_lowercase().as_str() {
        "title" | "vn" => Ok(state::LauncherStyle::Title),
        "desktop" | "sidebar" => Ok(state::LauncherStyle::Desktop),
        _ => Err(format!("unknown style `{s}` (expected title or desktop)")),
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    init_tracing();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            error!("{err}");
            eprintln!("open-mahoyo: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn modes_are_exclusive_and_default_to_launcher() {
        let c = Cli::try_parse_from(["open-mahoyo"]).unwrap();
        assert!(!c.demo && c.game.is_none() && c.inspect.is_none());
        assert_eq!(c.lang, None);

        assert!(Cli::try_parse_from(["open-mahoyo", "--demo", "--game", "/x"]).is_err());
        assert!(
            Cli::try_parse_from(["open-mahoyo", "--demo", "--json"]).is_err(),
            "--json needs --inspect"
        );
        let c = Cli::try_parse_from([
            "open-mahoyo",
            "--demo",
            "--lang",
            "ja",
            "--smoke-frames",
            "120",
        ])
        .unwrap();
        assert!(c.demo);
        assert_eq!(c.lang, Some(Language::Ja));
        assert_eq!(c.smoke_frames, Some(120));
        let c =
            Cli::try_parse_from(["open-mahoyo", "--inspect", "/games/mahoyo", "--json"]).unwrap();
        assert_eq!(
            c.inspect.as_deref(),
            Some(std::path::Path::new("/games/mahoyo"))
        );
    }
}
