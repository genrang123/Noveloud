# Noveloud Native

Noveloud helps readers and publishers create audiobooks on Windows. A book can have multiple volumes, original and translated editions, voice assignments and saved recordings. Readers can review text and audition voices before exporting a chaptered M4B or MP3 files.

## Platform

Studio uses [Rust](native/crates/), [Slint](native/ui/) and SQLite. Studio uses [TTS workers](native/worker/) for local speech synthesis and FFmpeg for audio export. See the [Studio guide](native/README.md) for setup and supported workflows.

## Product decisions

- [Book selection, chapter scope and audio production](docs/noveloud-40/01-san-pham.md)
- [Speech providers, voice library and cost controls](docs/noveloud-43/01-san-pham.md)
- [Compatibility with existing libraries](native/WEBAPP-CUTOVER.md)
- [Verified behavior and remaining limits](native/ACCEPTANCE.md)
