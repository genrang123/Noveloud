# Third-Party Notices

For the Windows application, see the [Native license review](native/packaging/LICENSE-REVIEW.md) and [bundled notices](native/packaging/notices/). The [static product page](docs/index.html) retains [Sakuga, React and Nunito notices](docs/landing/sakuga/). References below to the retired Studio web bundle point to its archived source revision.

## Sakuga VFX (`core.js` & Adapted Web Component Library)

- **Upstream repository:** https://github.com/finktheartist/sakuga-vfx
- **Pinned upstream commit:** `58e1fae697fde98957d4bdad21e9ae8184bed7bf`
- **Adapted shared core & tokens:**
  - [sakuga-core.js](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/components/sakuga-core.js) (canonical core; also served at `/assets/sakuga-fx.js`, composed into `/assets/slider.js`, and bundled via [frontend/src/shared/sakuga/runtimeBridge.cjs](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/frontend/src/shared/sakuga/runtimeBridge.cjs) into `/assets/studio-react.js`)
  - [sakuga-slider.js](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/components/sakuga-slider.js) (canonical slider; composed into `/assets/slider.js` and bundled via [frontend/src/shared/sakuga/runtimeBridge.cjs](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/frontend/src/shared/sakuga/runtimeBridge.cjs) into `/assets/studio-react.js`)
  - [sakuga-tokens.css](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/components/sakuga-tokens.css)
  - [sakuga-controls.css](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/components/sakuga-controls.css)
- **Adapted React 19 Shadow DOM Sakuga Web Components & gallery (`frontend/src/shared/sakuga/`, bundled into [studio-react.js](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/studio-react.js)):**
  - [frontend/src/shared/sakuga/shadowAdapter.jsx](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/frontend/src/shared/sakuga/shadowAdapter.jsx), [frontend/src/shared/sakuga/controls.jsx](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/frontend/src/shared/sakuga/controls.jsx), [frontend/src/shared/sakuga/demo.jsx](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/frontend/src/shared/sakuga/demo.jsx)
  - [frontend/src/shared/sakuga/button.jsx](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/frontend/src/shared/sakuga/button.jsx), [frontend/src/shared/sakuga/action.jsx](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/frontend/src/shared/sakuga/action.jsx), [frontend/src/shared/sakuga/select.jsx](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/frontend/src/shared/sakuga/select.jsx), [frontend/src/shared/sakuga/choiceRow.jsx](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/frontend/src/shared/sakuga/choiceRow.jsx), [frontend/src/shared/sakuga/toggle.jsx](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/frontend/src/shared/sakuga/toggle.jsx), [frontend/src/shared/sakuga/checkbox.jsx](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/frontend/src/shared/sakuga/checkbox.jsx), [frontend/src/shared/sakuga/progress.jsx](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/frontend/src/shared/sakuga/progress.jsx), [frontend/src/shared/sakuga/input.jsx](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/frontend/src/shared/sakuga/input.jsx), [frontend/src/shared/sakuga/toast.jsx](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/frontend/src/shared/sakuga/toast.jsx), [frontend/src/shared/sakuga/tabs.jsx](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/frontend/src/shared/sakuga/tabs.jsx)
- **Packaged license file:** [sakuga-fx.LICENSE.txt](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/sakuga-fx.LICENSE.txt)
- **Local feedback bridge & CSS:** [frontend/src/shared/sakuga/feedback.jsx](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/frontend/src/shared/sakuga/feedback.jsx) (bundled into [studio-react.js](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/studio-react.js)) and [frontend/src/styles/theme/sakuga-feedback.css](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/frontend/src/styles/theme/sakuga-feedback.css) (compiled to [sakuga-feedback.css](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/sakuga-feedback.css))

### Local Adaptations

1. Eliminated all runtime inline `<style>` tag injection from `document.head` and Shadow DOM roots so Noveloud's loopback CSP stays strictly `style-src 'self'` without hashes or `'unsafe-inline'`; all component CSS loads via external `<link rel="stylesheet" href="/assets/components/sakuga-controls.css">`.
2. Implemented a sleep-when-settled shared clock so idle components register 0 `requestAnimationFrame` callbacks and 0 local back-layer canvases; instances wake on user interaction and sleep immediately once springs settle.
3. Unified the shared engine under identical globals `window.SakugaFX === window.StoryAudiobookSakugaFX` with a single lazily created overlay canvas (`canvas.sakuga-fx.story-audiobook-sakuga-fx`) that reparents into an open modal `<dialog[open]>` top layer when needed.
4. Tuned the default canvas palette (`P`) and `--sk-*` design tokens to Noveloud's light studio theme (`#5D36FE`, `#FF5FA8`, `#C4B5FD`, `#1E193B`, `#FFFFFF`) with high-contrast accessibility overrides.
5. Enforced strict `prefers-reduced-motion: reduce` (initial + live change cancels timers/RAF, snaps springs to real state, and removes overlay and back canvases) and guarded browser APIs (`matchMedia`, `Path2D`, `requestAnimationFrame`, Canvas 2D) for Node test harnesses and unsupported browsers.

## Sakuga Button (`button.js` Exact Upstream File)

- **Upstream repository:** https://github.com/finktheartist/sakuga-vfx
- **Download source:** https://sakuga-vfx.vercel.app/button/button.js
- **Vendored runtime asset (exact unmodified bytes):** [button.js](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/button.js) (served at `/assets/button.js` and bundled lazily into `/assets/studio-react.js` after `sakuga-core.js` under strict `style-src 'self'`).
- **SHA-256:** `a44b5b453915ab99dc8f325f51cc11c1d1847fef1f207b6c11f14dbbab3d0fc8` (46,708 bytes)
- **Packaged license file:** [sakuga-fx.LICENSE.txt](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/sakuga-fx.LICENSE.txt)

## Sakuga Toast (`toast.js` Exact Upstream File)

- **Upstream repository:** https://github.com/finktheartist/sakuga-vfx
- **Download source:** https://sakuga-vfx.vercel.app/toast/toast.js
- **Vendored runtime asset (exact unmodified bytes):** [toast.js](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/toast.js) (served at `/assets/toast.js` and bundled lazily into `/assets/studio-react.js` after `sakuga-core.js` under strict `style-src 'self'`).
- **SHA-256:** `4280e2b7ddf444a8676c2df52afcc2fcedc680e8694855434fbd7673fd90c0ff` (45,403 bytes)
- **Packaged license file:** [sakuga-fx.LICENSE.txt](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/sakuga-fx.LICENSE.txt)

## Sakuga Tabs (`tabs.js` Exact Upstream File)

- **Upstream repository:** https://github.com/finktheartist/sakuga-vfx
- **Download source:** https://sakuga-vfx.vercel.app/tabs/tabs.js
- **Vendored runtime asset (exact unmodified bytes):** [tabs.js](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/tabs.js) (served at `/assets/tabs.js` and bundled lazily into `/assets/studio-react.js` after `sakuga-core.js` under strict `style-src 'self'`).
- **SHA-256:** `58bfdfa6c72ee78fc3704d6a63015b1d4f9f5f895ebb7261651f8509e5cc8682` (46,072 bytes)
- **Packaged license file:** [sakuga-fx.LICENSE.txt](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/sakuga-fx.LICENSE.txt)

## Sakuga Progress (`progress.js` Exact Upstream File)

- **Upstream repository:** https://github.com/finktheartist/sakuga-vfx
- **Download source:** https://sakuga-vfx.vercel.app/progress/progress.js
- **Vendored runtime asset (exact unmodified bytes):** [progress.js](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/progress.js) (served at `/assets/progress.js` and bundled lazily into `/assets/studio-react.js` after `sakuga-core.js` under strict `style-src 'self'`).
- **SHA-256:** `195ee9641c1267fc159f48dae178dba67b46d779719bd40fbfaf6958274d55b3` (52,529 bytes)
- **Packaged license file:** [sakuga-fx.LICENSE.txt](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/sakuga-fx.LICENSE.txt)

## Sakuga Slider (`slider.js` Upstream Reference Copy)

- **Upstream repository:** https://github.com/finktheartist/sakuga-vfx
- **Download source:** https://sakuga-vfx.vercel.app/slider/slider.js
- **Vendored reference copy (exact unmodified bytes):** [vendor/sakuga-vfx/slider.js](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/vendor/sakuga-vfx/slider.js)
- **SHA-256:** `979c968d1ae99339ddbaa2b4a9a3ec3407fbad58b7487d24a1fee85a3b7db860` (47,685 bytes)
- **Packaged license file:** [sakuga-fx.LICENSE.txt](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/sakuga-fx.LICENSE.txt)
- **Adapted runtime component:** [sakuga-slider.js](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/components/sakuga-slider.js) (served standalone-compatible at `/assets/slider.js` and bundled into `/assets/studio-react.js` under strict `style-src 'self'`).

## Sakuga Radio (`radio.js` Upstream Reference Copy)

- **Upstream repository:** https://github.com/finktheartist/sakuga-vfx
- **Download source:** https://sakuga-vfx.vercel.app/radio/radio.js
- **Vendored reference copy (exact unmodified bytes, test reference only — not bundled into app):** [vendor/sakuga-vfx/radio.js](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/vendor/sakuga-vfx/radio.js)
- **SHA-256:** `ae88918ed1fb262bc449111e93a47158be51c134f8f20d0e6757b6204dc38f13` (44,922 bytes)
- **Packaged license file:** [sakuga-fx.LICENSE.txt](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/sakuga-fx.LICENSE.txt)

### Interaction Triggers in Noveloud

- **Book import / append volume success:** Short `burst` + `shards` (~280–420ms) anchored at the visible `#toast-banner` success edge after `POST /api/projects/import` or `POST /api/projects/{id}/volumes` succeeds.
- **Audio playback start:** Small `ring` + `kira` (~340–400ms) fired once per owner-selected chapter or merged-volume source on the real `<audio>` `playing` event; pending state is cleared on error/rejection and consumed on first play so rebuffering or pause/resume never repeats it.
- **Background generation completion:** Compact `burst` + `kira` (~300–420ms) anchored at `#phase-strip` only after actively observing the same `(project, run, volume, job.started_at)` transition from `active: true` to `status: "completed"` with fully current audio stats (`action === "finished"`).

### License Text (MIT)

```text
MIT License

Copyright (c) 2026 Justin Finkelman

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Country flags in the landing page language picker

The 14 bundled SVGs come from the 4:3 set in `flag-icons` v7.8.0. Copyright © 2013 Panayiotis Lipiridis. Distributed under the MIT License. [Upstream artwork](https://github.com/lipis/flag-icons/tree/v7.8.0/flags/4x3) · [Bundled license](docs/landing/flags/LICENSE)

## Nunito (Self-Hosted WOFF2 Variable Font, Normal & Italic)

- **Upstream project:** The Nunito Project Authors (https://github.com/googlefonts/nunito), distributed via official Google Fonts repository (`https://github.com/google/fonts`, pinned commit `8b0a1d0f5983c89bc2b93f1b5fb55f9e252744b5`, path `ofl/nunito/`)
- **License:** SIL Open Font License, Version 1.1 (`OFL-1.1`)
- **Copyright:** `Copyright 2014 The Nunito Project Authors (https://github.com/googlefonts/nunito)`
- **Packaged OFL license file:** [nunito.OFL.txt](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/fonts/nunito.OFL.txt) (exact upstream `ofl/nunito/OFL.txt`, 4,385 bytes, SHA-256 `580df76c95a1ec5ab878ceb25bb3d85c6a076804e9c970c8c6972aea775fdf65`)
- **Vendored runtime WOFF2 assets (`src/story_audiobook/web/static/fonts/`, lossless WOFF2 conversion of complete unmodified upstream TTFs via Google `woff2` encoder; served at `/assets/fonts/*.woff2` with `font/woff2` under strict `font-src 'self'`):**
  - `nunito-wght-normal.woff2` — 101,068 bytes, SHA-256 `299e1e8dca22120832a9fdac70eccd155d3686099f2da35ab938ebdb21508793` (from unmodified `ofl/nunito/Nunito[wght].ttf`, 276,932 bytes, SHA-256 `bb55a5ca5c2042335b3991af27c4d0705d0ef41cac6164ac737fd8f2a1e85207`)
  - `nunito-wght-italic.woff2` — 110,712 bytes, SHA-256 `45b0237108ae43215beacb4f3dc2da06fe1aabcf5b3983ef1747a69b15221e24` (from unmodified `ofl/nunito/Nunito-Italic[wght].ttf`, 281,832 bytes, SHA-256 `b520cc871868b0acfca1beda875df7f4a44ebce914f8a89f83977fc9c09529c8`)

## IBM Plex Mono (Self-Hosted WOFF2 Regular 400)

- **Upstream project:** IBM Corp. (https://github.com/IBM/plex), distributed via official Google Fonts repository (`https://github.com/google/fonts`, pinned commit `431022a4eeb0e1009ba0126f41353d8ca2375a2a`, path `ofl/ibmplexmono/`)
- **License:** SIL Open Font License, Version 1.1 (`OFL-1.1`)
- **Copyright:** `Copyright 2017 IBM Corp. All rights reserved.`
- **Packaged OFL license file:** [ibm-plex-mono.OFL.txt](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/fonts/ibm-plex-mono.OFL.txt) (exact upstream `ofl/ibmplexmono/OFL.txt`, 4,456 bytes, SHA-256 `7e6b2818edbd8f6a01ae80641cc8f16a51080d08fb4e532be3a0b6f74adb07da`)
- **Vendored runtime WOFF2 asset (`src/story_audiobook/web/static/fonts/`, lossless WOFF2 conversion of complete unmodified upstream TTF via Google `woff2` encoder; served at `/assets/fonts/*.woff2` with `font/woff2` under strict `font-src 'self'`):**
  - `ibm-plex-mono-400-normal.woff2` — 39,244 bytes, SHA-256 `2517f26d6ae162e4cf0b6acd00e101d2dd79d2c8a6cdf2dff22c096f824c884b` (from unmodified `ofl/ibmplexmono/IBMPlexMono-Regular.ttf`, 135,580 bytes, SHA-256 `6a3412f058c7d8dfd9170c41e85ade48e5156ecb89356110ca57a0a27734af46`)

## React, ReactDOM & Scheduler (`react` 19.3.1, `react-dom` 19.3.1, `scheduler` 0.28.0)

- **Upstream repository:** https://github.com/react/react (`packages/react`, `packages/react-dom`, `packages/scheduler`)
- **Pinned versions (via `package.json`, `frontend/package.json`, and root `package-lock.json`):**
  - `react` `19.3.1`
  - `react-dom` `19.3.1`
  - `scheduler` `0.28.0`
- **Bundled runtime asset:** [studio-react.js](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/studio-react.js) (single prebuilt Studio React 19 bundle compiled locally from ES/JSX modules in `frontend/src/` via `npm ci && npm run build` and served offline at `/assets/studio-react.js` without Node.js or npm at runtime)
- **License:** MIT License (`MIT`)
- **Copyright:** `Copyright (c) Meta Platforms, Inc. and affiliates.`

### License Text (MIT)

```text
MIT License

Copyright (c) Meta Platforms, Inc. and affiliates.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Tailwind CSS (`tailwindcss` 3.4.19)

- **Upstream repository:** https://github.com/tailwindlabs/tailwindcss
- **Pinned version (via `package.json`, `frontend/package.json`, and root `package-lock.json`):** `tailwindcss` `3.4.19`
- **Generated runtime CSS assets:** [tailwind.css](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/tailwind.css), [styles.css](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/styles.css), [omni-batch.css](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/omni-batch.css), and [sakuga-feedback.css](https://github.com/genrang123/Noveloud/blob/c4256bc10edc24cfc94581664e59fa8679ac72ac/src/story_audiobook/web/static/sakuga-feedback.css) (compiled at build time from `frontend/src/`, `frontend/src/styles/theme/`, and `frontend/tailwind.config.cjs` with `corePlugins.preflight: false` and served offline under `/assets/` with strict `style-src 'self'`)
- **License:** MIT License (`MIT`)
- **Copyright:** `Copyright (c) Tailwind Labs, Inc.`

### License Text (MIT)

```text
MIT License

Copyright (c) Tailwind Labs, Inc.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## pykakasi (`pykakasi>=2.3,<3`, verified `2.3.0`)

- **Upstream repository:** https://codeberg.org/miurahr/pykakasi
- **Author / Maintainer:** Hiroshi Miura (`miurahr@linux.com`)
- **License:** GNU General Public License v3.0 or later (`GPL-3.0-or-later`)
- **Runtime usage in Noveloud:** Installed as a host Python dependency (`pyproject.toml`, offline dictionary wheel ~2.4 MB) and lazily invoked solely on the app host (`src/story_audiobook/speech/espeak_japanese.py` via `TtsSession._speech_request`) to convert Japanese Kanji/CJK words to kana readings before offline Japanese eSpeak NG synthesis. Original Japanese project text, user edits, exports, standalone worker interpreters, and non-eSpeak engines remain unchanged.

> **Note on build-time and test tooling:** `esbuild` (`0.28.2`, MIT License), `postcss` (`8.5.34`, MIT License), and `postcss-import` (`15.1.0`, MIT License) are development-only tools installed via `npm ci` for `npm run build` (`frontend/scripts/build.mjs` and `frontend/scripts/build-theme.mjs`) and repository dev/E2E test fixtures. They are not bundled into runtime web assets and are never required when installing or running the Python wheel/sdist offline.
