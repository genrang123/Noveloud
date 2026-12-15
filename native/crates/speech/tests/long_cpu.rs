//! Run with READER_LONG_CPU_ENGINES=kokoro,supertonic and --ignored --nocapture.
//! Use the workspace runtime or select an existing model and Python explicitly.
#[path = "../../../test-support/long_cpu.rs"]
mod workload;
use anyhow::{Context, Result, bail, ensure};
use reader_speech::{
    Engine, WorkerConfig, discover_engine_config_in, discover_worker_script_in,
    discover_workspace_root,
};

#[test]
#[ignore = "Requires local Kokoro or Supertonic, see native/README.md"]
fn long_cpu_offline_synthesis() -> Result<()> {
    let root = discover_workspace_root()?;
    let selected =
        std::env::var("READER_LONG_CPU_ENGINES").context("Select offline engines explicitly")?;
    for name in selected.split(',') {
        let engine: Engine = name.trim().parse()?;
        ensure!(
            matches!(engine, Engine::Kokoro | Engine::Supertonic),
            "Expected kokoro or supertonic"
        );
        let prefix = format!("READER_LONG_CPU_{}", engine.as_str().to_ascii_uppercase());
        let config = match (
            std::env::var_os(format!("{prefix}_PYTHON")),
            std::env::var_os(format!("{prefix}_MODEL")),
        ) {
            (Some(python), Some(model)) => {
                WorkerConfig::new(engine, python, discover_worker_script_in(&root)?, model)
            }
            (None, None) => discover_engine_config_in(&root, engine)?,
            _ => bail!("Set both {prefix}_PYTHON and {prefix}_MODEL"),
        };
        workload::measure(config)?;
    }
    Ok(())
}
