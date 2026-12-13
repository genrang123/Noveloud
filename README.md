<a id="readme-top"></a>

<div align="center">
  <img src="src/story_audiobook/web/static/favicon.svg" alt="" width="72" height="72">
  <h1>StoryAudiobook</h1>
  <p>Turn EPUB books and text-based PDFs into multi-voice audiobooks on Windows.<br>Choose an edition, cast the characters, review the narration, and export chapter MP3s or a single M4B audiobook with a table of contents.</p>
  <p><strong><a href="#installation">Install and launch Studio</a></strong></p>
  <img src="docs/images/storyaudiobook-en.gif" width="960" alt="StoryAudiobook demo showing chapter selection, character voices, translation review, and MP3 and M4B export.">
  <p><a href="docs/landing/the-letter.mp3">Listen to the 12-second English sample</a> · <a href="docs/HUONG_DAN_NANG_CAO.md">Advanced guide (Vietnamese)</a> · <a href="https://github.com/genrang123/StoryAudiobook/issues/new">Report a bug or request a feature</a></p>
</div>

<details>
  <summary><strong>Table of contents</strong></summary>
  <ol>
    <li><a href="#about">About the project</a></li>
    <li><a href="#installation">Install on Windows</a></li>
    <li><a href="#connect-an-ai-agent">Connect an AI agent</a></li>
    <li><a href="#first-audiobook">Create your first audiobook</a></li>
    <li><a href="#voices">Choose a speech engine and cast your characters</a></li>
    <li><a href="#project-status">Project status</a></li>
    <li><a href="#development">Development and contributions</a> · <a href="#testing">Run the tests</a></li>
    <li><a href="#licensing">License</a> · <a href="#project-contact">Contact</a> · <a href="#credits">Acknowledgments</a></li>
  </ol>
</details>

<a id="gioi-thieu"></a>
<a id="about"></a>

## About the project

StoryAudiobook identifies the narrator and speakers in a manuscript so you can give each role its own voice. You can produce several editions from the same source, such as a Japanese reading of the original and a French translation. Studio synthesizes the speech and merges the audio on your PC.

![Studio showing the three chapters of The Coastal Lighthouse on the left, the narration in the center, and the merged MP3 download on the right.](docs/images/studio-reading-en.webp)

The demo and audio sample feature *The Letter in the Bottle*, the first chapter of *The Coastal Lighthouse*. Two AI voices read the narration and the letter. To hear the sample offline, open `docs/index.html` in a browser and select English.

**Output languages.** A new audiobook defaults to the book’s language. The 14 supported audio languages are Vietnamese, US English, Mandarin Chinese (Simplified Chinese text), Japanese, Korean, French, German, Spanish, Italian, Portuguese, Russian, Hindi, Thai, and Indonesian. You confirm the source language separately for each volume. Studio’s interface is available in Vietnamese and English. The product introduction page supports all 14 languages.

**Built with.** FastAPI and Uvicorn serve Studio on `127.0.0.1`. The interface uses React 19, Tailwind CSS, and Sakuga controls. SQLite stores your projects. Local speech engines generate the narration, and FFmpeg encodes and merges the audio.

<a id="cai-dat-va-chay"></a>
<a id="installation"></a>

## Install on Windows

Install **64-bit Python 3.11 or later**. The PowerShell commands below use Python 3.12 and Git. The Python package includes the built Studio interface.

```powershell
git clone https://github.com/genrang123/StoryAudiobook.git
cd StoryAudiobook
py -3.12 -m venv .venv
.\.venv\Scripts\python.exe -m pip install -e .
.\.venv\Scripts\python.exe -m story_audiobook
```

Leave PowerShell running and open Studio in your browser. Your library defaults to `Documents\StoryAudiobook`, including when Windows redirects Documents to OneDrive. [Open Studio on this PC](http://127.0.0.1:8765/)

Before creating your first audiobook, open **Settings** and configure these two sections:

| Section | What to configure |
| --- | --- |
| **Voices & FFmpeg** | Install a speech engine for your output language. Add an FFmpeg build with the `libmp3lame` encoder to your `PATH`, then check FFmpeg in Studio. The initial model download requires internet access. |
| **AI Connection** | Enter the base URL, model name, and API key if your server requires one. Select **Test AI connection**, then **Save settings**. The server must support an OpenAI-compatible API and accept `max_tokens: 131072`, including for the connection test. |

**What leaves your PC?** Studio reads imported files locally. Before sending text to AI for the first time, it shows you the destination and asks for confirmation. The initial scan can send the full text of a volume. Segmentation uses the full chapter. To resolve temporary character identities, Studio sends the full character registry with relevant source excerpts and neighboring passages. It uses the whole chapter when the evidence is dense or cannot be located reliably. Studio translates long chapters in smaller groups with volume and chapter context, relevant character profiles, the preceding translation and a preview of the following passages. Continuing a paused translation reuses validated groups when the source and settings still match. Your AI provider may charge for these requests. Windows Credential Manager stores your API key. Speech synthesis and MP3 merging run locally. [Configuration details (Vietnamese)](docs/HUONG_DAN_NANG_CAO.md#cai-dat-ban-dau)

<details>
  <summary>Use a different library or reopen a project from the old desktop app</summary>

Close `StoryAudiobook.exe` to release the project lock. If your books are in the default library, use the launch command above. For books stored elsewhere, pass the **parent directory** containing the projects:

```powershell
.\.venv\Scripts\python.exe -m story_audiobook --port 8765 --library "D:\Audiobooks\Library" --max-upload-mb 100
```

Run `.\.venv\Scripts\python.exe -m story_audiobook --help` to see the available options. [Upgrade and backup guide (Vietnamese)](docs/HUONG_DAN_NANG_CAO.md)

</details>

## Connect an AI agent

Install the optional MCP adapter with `.\.venv\Scripts\python.exe -m pip install -e ".[mcp]"`. Keep Studio running and configure your MCP client to launch the same Python executable with `-m story_audiobook.mcp_server --port 8765` over stdio. By default the agent can inspect project metadata, jobs, failed batches and production token usage across the local library. Access to manuscript text and production controls requires separate opt-in flags. See the [MCP setup guide and client configuration](docs/MCP.md).

<a id="su-dung"></a>
<a id="first-audiobook"></a>

## Create your first audiobook

1. **Import a book.** Select an EPUB or a text-based PDF. Confirm the book language and the audio language before creating the project. Studio reads the language from EPUB metadata when available. Leave the audio language set to match the book to narrate the original. Choose another language here to start with a translation.
2. **Cast and produce the audiobook.** Review the included chapters, analyze the text, assign voices to the narrator and characters, generate chapter audio, and merge the volume. A translated audio version adds a translation step with a side-by-side review. Use **Auto** to continue through the steps or run them individually.
3. **Export the selected version.** Download chapter MP3s, the merged MP3 or a chaptered M4B from the output pane. If you later edit a line or change a voice, **Previous export** lets you listen to an earlier version while preparing the new one.
4. **Add another audio language.** Open the project and add a language in the audio version selector. Each version uses the same book and characters and keeps its own voice assignments and recordings. Selecting an existing version reopens it without running translation or speech synthesis.

![The Vietnamese original and English translation of The Letter in the Bottle, with controls to edit and preview each line.](docs/images/doi-chieu-ban-dich.webp)

### Compare AI token usage

Open **Settings → Status & Tokens → Per-run usage history**. The **Production** view groups the initial job with continuations for the same project version, language and chapter scope. Production duration excludes the time between jobs. Use **Compare** to see the difference by step, or open a production to inspect its jobs and translation batches. **Individual jobs** also lists AI connection tests. Use **Refresh** to update an active run.

Each explicit rerun starts a new production. You can redo just one step, rerun from that step through the final merge, or rerun all steps from analysis for the selected volume or book. Original-language editions skip translation. Choose **Continue** after an interruption to resume the existing production. A request with an uncertain outcome still requires confirmation before Studio sends it again.

Each connection attempt has a 20-second setup limit. Once connected, Studio waits up to 300 seconds by default for the next response data. If a job stops, the output pane lists affected chapters and batches, the failure type, and separate connection and HTTP wait times when available. Studio rechecks saved translations on **Continue** and accepts an extra top-level `invalid: false` flag only when all other translation checks pass.

If narration and dialogue overlap by one sentence or leave a one-sentence gap, **Continue** can recover the saved analysis locally when the original quotation marks establish the boundary. For ambiguous cases, Studio may send the disputed sentence and its two neighbors to the AI provider for a billable check. It validates the full sequence before proceeding and leaves manual edits intact.

Failed requests count when the server reports usage. An asterisk marks incomplete figures. Older jobs without production IDs remain separate, and requests without a job ID remain in the library totals. Studio stores usage in `token-usage.db` with project and chapter titles, request metadata and character counts. It excludes passage text, translations and API keys.

### Export a chaptered M4B

Once the selected edition has a current merged MP3, choose **Export M4B** in the output pane. Studio fills in the title and uses the designated JPEG or PNG cover from the selected volume’s EPUB. Whole-book exports use the first volume. If the source has no title, Studio uses the project name. If it has no usable cover, the audiobook downloads without cover art. You can edit the title, choose a different JPEG or PNG (up to 5 MiB), and enter the author and narrator. Studio uses FFmpeg and FFprobe to package the existing narration as an AAC audiobook with named chapters. Your browser downloads the `.m4b` file, ready to open in an audiobook player.

For older projects with only a merged recording, Studio needs reliable chapter timings. If it asks for them, regenerate the chapter audio and merge the volume again before exporting.

<a id="giong-doc"></a>
<a id="voices"></a>

## Choose a speech engine and cast your characters

| Speech engine | When to use it |
| --- | --- |
| **VieNeu** | Narrate a Vietnamese edition. |
| **Kokoro ONNX** | Produce an English or Mandarin Chinese edition. |
| **eSpeak NG 1.52.0** | Use CPU synthesis for the 13 output languages other than Vietnamese. For Japanese, Studio keeps kanji in the displayed text and converts it to kana for synthesis. |
| **OmniVoice** | Give the narrator or a character a voice based on your own samples. Studio filters speakers by the language of the selected edition. |
| **Supertonic 3** | Produce an English edition on the CPU. Its terms require you to disclose that the audio is machine-generated when publishing it. [OpenRAIL license](https://huggingface.co/Supertone/supertonic-3/blob/3cadd1ee6394adea1bd021217a0e650ede09a323/LICENSE) |

To add an OmniVoice speaker, open **Settings → Voices & FFmpeg → OmniVoice → Add voice**. Provide **1–8 neutral samples**, each **1–20 seconds** long. You can also add happy, sad, and angry samples. Select the languages you intend to use for that speaker. For example, *Mai Anh* below can be assigned to Vietnamese, English, or French editions. You can edit those language tags later without uploading the recordings again. [Batch voice import guide (Vietnamese)](docs/HUONG_DAN_NANG_CAO.md#them-nhieu-giong)

<img src="docs/images/giong-omnivoice.webp" width="400" alt="OmniVoice speaker setup for Mai Anh, with Vietnamese, English, and French selected and one neutral recording attached.">

<p align="right"><a href="#readme-top">Back to top ↑</a></p>

<a id="hien-trang"></a>
<a id="project-status"></a>

## Project status

Studio supports multi-volume books, multiple language editions in a single project, and reopening previously exported MP3s. Chapter splitting and character profile editing are not yet available in the browser. [Product scope](PRODUCT.md) · [Open issues and feature proposals](https://github.com/genrang123/StoryAudiobook/issues)

<a id="dong-gop"></a>
<a id="development"></a>

## Development and contributions

When reporting a bug, include the workflow step, source file format, output language, speech engine, and expected result. A short sample that reproduces the issue is enough. For a code contribution, create a branch and describe how you verified the change in your pull request. [Open an issue](https://github.com/genrang123/StoryAudiobook/issues/new) · [Pull requests](https://github.com/genrang123/StoryAudiobook/pulls)

<a id="build-frontend"></a>

### Build the frontend

Frontend development requires **Node.js 22 or later**. From the repository root, run:

```powershell
npm ci
npm run build
npm run check:theme
```

React source lives in `frontend/src/`. The build writes the packaged Studio assets to `src/story_audiobook/web/static/`. After changing a Sakuga component shared with the product introduction page, run `npm run build:landing` to update the offline assets in `docs/landing/`. [Studio design](DESIGN.md)

<a id="kiem-thu"></a>
<a id="testing"></a>

### Run the tests

```powershell
.\.venv\Scripts\python.exe -m pip install -e ".[dev]"
.\.venv\Scripts\python.exe -m pytest
.\.venv\Scripts\python.exe -m ruff check src tests
.\.venv\Scripts\python.exe -m mypy src
.\.venv\Scripts\python.exe -m pyright --pythonpath .venv\Scripts\python.exe src
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\test-web-e2e.ps1 -IncludeHttpRegression
```

The browser tests use Chrome or Edge and the dependencies installed by `npm ci`. [Version 0.1.1 release assessment](docs/RELEASE_READINESS.md)

<a id="giay-phep"></a>
<a id="licensing"></a>

## License

This repository has no project-wide license for StoryAudiobook. Third-party libraries, fonts, icons, speech models, and voices have their own licenses. Before distributing an audiobook, check the terms for the engine and voices used to produce it. [Third-party notices](THIRD_PARTY_NOTICES.md)

<a id="lien-he"></a>
<a id="project-contact"></a>

## Contact

Use GitHub Issues to contact the maintainer, report a problem, or suggest a feature. [StoryAudiobook repository](https://github.com/genrang123/StoryAudiobook) · [GitHub Issues](https://github.com/genrang123/StoryAudiobook/issues)

<a id="ghi-nhan"></a>
<a id="credits"></a>

## Acknowledgments

- Studio’s interactive controls use [Sakuga VFX](https://github.com/finktheartist/sakuga-vfx).
- The product introduction page uses [flag-icons](https://github.com/lipis/flag-icons) in its language picker.
- This README follows the structure of [Best-README-Template](https://github.com/othneildrew/Best-README-Template).

<p align="right"><a href="#readme-top">Back to top ↑</a></p>
