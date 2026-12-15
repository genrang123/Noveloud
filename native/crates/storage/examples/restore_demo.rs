//! Restore only the demo database, never replacing an existing folder.
use anyhow::{Context, Result, ensure};
use reader_storage::editing::restore_demo;
use std::{env, path::PathBuf};

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let source = PathBuf::from(
        args.next()
            .context("Expected a demo snapshot or project.db")?,
    );
    let destination = PathBuf::from(args.next().context("Expected a new project folder")?);
    ensure!(args.next().is_none(), "Expected exactly two paths");
    restore_demo(&source, &destination)?;
    println!("Demo database restored. Media files are not included.");
    Ok(())
}
