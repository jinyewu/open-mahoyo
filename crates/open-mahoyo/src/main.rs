//! Native macOS application entrypoint for `open-mahoyo`.
//! Owned by Claude.

mod app;
mod input;
mod inspect;

use clap::{ArgGroup, Parser};
use mahoyo_assets::{SteamAssetSource, SyntheticAssetSource};
use mahoyo_core::{AssetSource, Language};
use mahoyo_vm::{DemoEngine, MahoyoRuntime};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use tracing::error;
use tracing_subscriber::EnvFilter;

/// Native Metal engine for Steam *Witch on the Holy Night* (1.1, App ID 2052410).
#[derive(Debug, Parser)]
#[command(name = "open-mahoyo", version, about)]
#[command(group(ArgGroup::new("mode").required(true).args(["demo", "inspect", "game"])))]
struct Cli {
    /// Play the built-in synthetic demo script in a Metal window.
    #[arg(long)]
    demo: bool,

    /// Inspect a Steam 1.1 game directory and exit (no window).
    #[arg(long, value_name = "GAME_DIR")]
    inspect: Option<PathBuf>,

    /// Run the real game from a Steam 1.1 game directory.
    #[arg(long, value_name = "GAME_DIR")]
    game: Option<PathBuf>,

    /// Starting `.chs` script name for `--game` (e.g. `1_0.chs`, `1_1.chs`, `start_script.chs`).
    #[arg(long, value_name = "SCRIPT", requires = "game")]
    script: Option<String>,

    /// Text language: zh-Hans | zh-Hant | ja | en.
    #[arg(long, default_value = "zh-Hans", value_parser = input::parse_language)]
    lang: Language,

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
    let opts = app::RunOptions {
        smoke_frames: cli.smoke_frames,
        fullscreen: cli.fullscreen,
        mute: cli.mute,
        resume: cli.resume,
    };
    if let Some(dir) = cli.inspect {
        return run_inspect(dir, cli.json);
    }
    let session = if let Some(dir) = cli.game {
        let source = Arc::new(
            SteamAssetSource::open(&dir)
                .map_err(|e| format!("cannot open {}: {e}", dir.display()))?,
        );
        let engine =
            MahoyoRuntime::from_steam_script(Arc::clone(&source), cli.lang, cli.script.as_deref())
                .map_err(|e| format!("failed to start runtime: {e}"))?;
        let assets: Arc<dyn AssetSource> = source;
        app::Session {
            engine: Box::new(engine),
            assets,
            language: cli.lang,
            save_path: app::save_path("game-quick"),
            auto_save_path: Some(app::save_path("game-auto")),
            title: "open-mahoyo · 魔法使いの夜".into(),
        }
    } else {
        app::Session {
            engine: Box::new(DemoEngine::new(cli.lang)),
            assets: Arc::new(SyntheticAssetSource::new()),
            language: cli.lang,
            save_path: app::save_path("demo-quick"),
            auto_save_path: None,
            title: "open-mahoyo · demo".into(),
        }
    };
    app::run(session, opts)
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
    fn modes_are_exclusive_and_required() {
        assert!(Cli::try_parse_from(["open-mahoyo"]).is_err());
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
        assert_eq!(c.lang, Language::Ja);
        assert_eq!(c.smoke_frames, Some(120));
        let c =
            Cli::try_parse_from(["open-mahoyo", "--inspect", "/games/mahoyo", "--json"]).unwrap();
        assert_eq!(
            c.inspect.as_deref(),
            Some(std::path::Path::new("/games/mahoyo"))
        );
        assert_eq!(c.lang, Language::ZhHans, "default language");
    }
}
