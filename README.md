<a id="readme-top"></a>

<div align="center">
  <img src="docs/landing/noveloud.png" alt="" width="72" height="72">
  <h1>Noveloud</h1>
  <p>Turn books into multi-voice audiobooks on Windows. Review a translation, cast the characters and export MP3 files or a chaptered M4B.</p>
  <p><a href="#installation">Get started</a> · <a href="native/README.md">Hướng dẫn tiếng Việt</a> · <a href="docs/landing/the-letter.mp3">Listen to a sample</a></p>
</div>

Noveloud Studio is a Windows x64 desktop application built with Rust, Slint and SQLite. The [Cargo workspace](native/Cargo.toml) contains Studio, Setup, the MCP adapter and the speech workers. The [product page](docs/index.html) opens independently in a browser.

<a id="installation"></a>

## Install on Windows

The current build is an unsigned internal preview. Use a copy of your library for evaluation. See the [installation and data guide](native/README.md#chọn-nơi-lưu-sách-và-model) and [acceptance notes](native/ACCEPTANCE.md).

1. Open Noveloud from the installer or the portable folder. Audio export requires FFmpeg and FFprobe. Follow the instructions for your package.
2. Open **Settings → Audio** to install a local speech engine. Local models use isolated Python environments managed by Studio.
3. Choose **Create Audio**, add an EPUB and choose a voice. For multiple voices, configure character analysis and review the assignments. Choose a destination and export a single MP3, numbered chapter files or an M4B with chapters.

AI analysis and translation can send text to your configured providers and incur charges. Review the destination and scope before approving a request. Check task status before retrying an interrupted request.

## Connect an AI agent

MCP is off by default. Enable it in Studio and configure the client to launch `reader-mcp.exe` over stdio. Access to manuscript text and production controls requires separate permissions in Studio and the adapter. See the [MCP guide](docs/MCP.md).

## Build from source

Use Rust stable 1.95 or later and a Windows x64 C/C++ toolchain. Follow the [Native build guide](native/README.md#build-từ-mã-nguồn) to configure the compiler. Open PowerShell at the repository root to build and launch Studio.

```powershell
cd native
.\tools\Invoke-HeavyCheck.ps1 { cargo build --release --locked --workspace --bins }
.\target\release\story-audiobook-native.exe
```

Follow the [packaging guide](native/packaging/README.md) to create the Windows installer or portable package. The four files embedded from [worker/](native/worker/) are byte-sensitive. Preserve their line endings.

## Testing

Run these checks from `native/`. The compatibility tests use an [isolated reference](native/README.md#môi-trường-kiểm-thử-tương-thích) and synthetic books. The reference stays outside the application package. The last two commands require the archived snapshot described in [migration and recovery](native/WEBAPP-CUTOVER.md).

```powershell
cargo fmt --all --check
cargo test --locked -p reader-core
python -I -S -B worker/test_standalone.py
.\tools\Use-TestReference.ps1
.\tools\Invoke-HeavyCheck.ps1 { cargo test --locked --workspace }
```

For previous library formats, see [migration and recovery](native/WEBAPP-CUTOVER.md). For design and feature decisions, see [Design](DESIGN.md) and [Product](PRODUCT.md).

## License and support

This repository has no project-wide license. Check the terms for each model, voice and third-party component before distributing audio or software. See the [third-party notices](THIRD_PARTY_NOTICES.md) and [packaging license review](native/packaging/LICENSE-REVIEW.md).

[Report a bug or suggest a feature](https://github.com/genrang123/Noveloud/issues/new). Include the workflow step, source format, output language, speech engine and expected result. Use a small synthetic sample and omit private text and credentials.
