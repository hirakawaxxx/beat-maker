use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use beat_maker_core::{
    PersistenceError, ProjectState, load_project_json, save_project_json_atomic,
};
use beat_maker_mcp::BeatMakerServer;
use rmcp::ServiceExt;
use rmcp::transport::stdio;

fn parse_project_arg() -> Result<Option<PathBuf>, String> {
    let mut args = std::env::args().skip(1);
    let mut project_path = None;

    while let Some(arg) = args.next() {
        if arg == "--project" {
            let value = args
                .next()
                .ok_or_else(|| "missing path after --project".to_string())?;
            project_path = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--project=") {
            if value.is_empty() {
                return Err("missing path in --project=<path>".to_string());
            }
            project_path = Some(PathBuf::from(value));
        } else {
            return Err(format!("unknown argument: {arg}"));
        }
    }

    Ok(project_path)
}

fn load_or_init_project(path: &Path) -> Result<ProjectState, PersistenceError> {
    match load_project_json(path) {
        Ok(project) => {
            tracing::info!(path = %path.display(), "loaded existing project file");
            Ok(project)
        }
        Err(PersistenceError::Io(err)) if err.kind() == ErrorKind::NotFound => {
            let project = ProjectState::demo_preset();
            save_project_json_atomic(&project, path)?;
            tracing::info!(path = %path.display(), "initialized new project file with demo preset");
            Ok(project)
        }
        Err(err) => Err(err),
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Reserve stdout strictly for JSON-RPC frames.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let project_path = parse_project_arg()?;
    let project = match &project_path {
        Some(path) => load_or_init_project(path)?,
        None => {
            tracing::info!("no --project provided; starting with in-memory demo preset");
            ProjectState::demo_preset()
        }
    };

    let server = BeatMakerServer::new(project, project_path);
    tracing::info!("starting beat-maker-mcp stdio server");

    let service = server.serve(stdio()).await?;
    service.waiting().await?;

    Ok(())
}
