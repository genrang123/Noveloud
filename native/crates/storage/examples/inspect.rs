//! Compare a library snapshot against Python without printing book text or paths.
use anyhow::{Context, Result, ensure};
use reader_storage::library;
use sha2::{Digest, Sha256};
use std::{env, path::PathBuf};

fn main() -> Result<()> {
    let folder = PathBuf::from(env::args_os().nth(1).context("Expected a library folder")?);
    let language = env::args().nth(2).context("Expected an edition code")?;
    let data = library(&folder)?;
    ensure!(
        data.unavailable.is_empty() && !data.books.is_empty(),
        "Library not fully readable"
    );
    for (index, book) in data.books.iter().enumerate() {
        for chapter in &book.chapters {
            let reading = book.read(chapter.id, &language)?;
            let mut digest = Sha256::new();
            for row in &reading.rows {
                digest.update(row.source.as_bytes());
                digest.update([0]);
                digest.update(row.translation.as_deref().unwrap_or("").as_bytes());
                digest.update([0]);
            }
            let mut cues = 0;
            if let Some(track) = &reading.track {
                digest.update(&track.peaks);
                for c in &track.timeline.cues {
                    digest.update(c.span.to_le_bytes());
                    digest.update(c.start.to_le_bytes());
                    digest.update(c.end.to_le_bytes());
                    cues += 1;
                }
            }
            println!(
                "{index} {} {} {} {} {} {} {:x}",
                book.run,
                chapter.volume,
                chapter.id,
                reading.rows.len(),
                cues,
                reading.track.is_some(),
                digest.finalize()
            );
        }
    }
    Ok(())
}
