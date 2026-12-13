"""Focused frontend tests for M4B export button, dialog, multipart POST, guards, i18n, and browser DOM."""

from __future__ import annotations

import json
from pathlib import Path
import textwrap

from _frontend_esm_support import (
    FRONTEND_SRC_DIR,
    check_frontend_files_syntax,
    run_frontend_esm,
)
from _studio_browser_harness import run_studio_browser_unit
from test_studio_i18n_core import _StaticI18nHtmlAuditParser  # pyright: ignore[reportPrivateUsage]

_M4B_FRONTEND_FILES = (
    FRONTEND_SRC_DIR / "app" / "StudioShell.jsx",
    FRONTEND_SRC_DIR / "features" / "studio" / "m4bExport.js",
    FRONTEND_SRC_DIR / "features" / "studio" / "components" / "M4bExportDialog.jsx",
    FRONTEND_SRC_DIR / "features" / "studio" / "components" / "OutputPane.jsx",
    FRONTEND_SRC_DIR / "features" / "studio" / "output.js",
    FRONTEND_SRC_DIR / "features" / "studio" / "state.js",
    FRONTEND_SRC_DIR / "features" / "studio" / "elements.js",
    FRONTEND_SRC_DIR / "features" / "studio" / "localeRefresh.js",
    FRONTEND_SRC_DIR / "features" / "studio" / "createStudioSession.js",
    FRONTEND_SRC_DIR / "features" / "studio" / "presentation" / "store.js",
    FRONTEND_SRC_DIR / "features" / "studio" / "presentation" / "viewModels.js",
    FRONTEND_SRC_DIR / "features" / "studio" / "events" / "shared.js",
    FRONTEND_SRC_DIR / "features" / "studio" / "events" / "workspaceAndOutput.js",
    FRONTEND_SRC_DIR / "features" / "settings" / "presentation" / "model.js",
    FRONTEND_SRC_DIR / "features" / "settings" / "presentation" / "updaters.js",
    FRONTEND_SRC_DIR / "i18n" / "catalogs" / "shell.json",
    FRONTEND_SRC_DIR / "i18n" / "catalogs" / "workspace.json",
)


def _render_ssr_shell_html() -> str:
    script = textwrap.dedent(
        """
        import React from "react";
        import { renderToString } from "react-dom/server";
        import { StudioShell } from "./frontend/src/app/StudioShell.jsx";
        import { StudioI18nProvider, createI18n } from "./frontend/src/i18n/index.jsx";

        const i18n = createI18n({
          window: null,
          document: null,
          storage: null,
          prepaint: false,
          exposeGlobal: false,
        });
        const html = renderToString(
          React.createElement(
            StudioI18nProvider,
            { i18n },
            React.createElement(StudioShell),
          ),
        );
        i18n.dispose();
        process.stdout.write(html);
        """
    )
    proc = run_frontend_esm(script, loader="jsx")
    return proc.stdout


def test_m4b_export_syntax_ssr_i18n_and_catalog_coverage() -> None:
    check_frontend_files_syntax(list(_M4B_FRONTEND_FILES))

    ssr_html = _render_ssr_shell_html()
    parser = _StaticI18nHtmlAuditParser()
    parser.feed(ssr_html)
    assert parser.unannotated_vi_text == [], f"Unannotated VI text in SSR shell: {parser.unannotated_vi_text}"
    assert parser.unannotated_vi_attrs == [], f"Unannotated VI attrs in SSR shell: {parser.unannotated_vi_attrs}"

    all_ssr_keys = sorted(set(parser.text_keys) | {val for _, _, val in parser.attr_keys})
    m4b_js_path = FRONTEND_SRC_DIR / "features" / "studio" / "m4bExport.js"
    vm_js_path = FRONTEND_SRC_DIR / "features" / "studio" / "presentation" / "viewModels.js"

    script = textwrap.dedent(
        f"""
        import assert from "node:assert/strict";
        import fs from "node:fs";
        import {{ createI18n }} from "./frontend/src/i18n/index.jsx";

        const ssrKeys = JSON.parse(__TEST_ARGS__[0]);

        const allCatalogs = createI18n({{
          window: null,
          document: null,
          storage: null,
          prepaint: false,
          exposeGlobal: false,
        }});
        assert.deepEqual(allCatalogs.getConflicts(), [], "Catalog conflicts detected");

        const shell = createI18n({{
          window: null,
          document: null,
          storage: null,
          catalogs: ["shell"],
          prepaint: false,
          exposeGlobal: false,
        }});
        const missingShell = ssrKeys.filter((k) => !shell.has(k, "en"));
        assert.deepEqual(missingShell, [], "Missing EN translations in shell.json");
        shell.setLocale("en", {{ persist: false }});
        for (const key of ssrKeys) {{
          const translated = shell.t(key);
          assert.ok(translated && translated !== key, `Expected non-identical EN translation for SSR key: ${{key}}`);
        }}
        shell.dispose();

        const workspace = createI18n({{
          window: null,
          document: null,
          storage: null,
          catalogs: ["workspace"],
          prepaint: false,
          exposeGlobal: false,
        }});
        const m4bSrc = fs.readFileSync({json.dumps(str(m4b_js_path))}, "utf8");
        const vmSrc = fs.readFileSync({json.dumps(str(vm_js_path))}, "utf8");
        const needed = new Set();
        const callRe = /\\b(?:core\\.)?t\\(\\s*(?:"((?:\\\\.|[^"\\\\])*)"|'((?:\\\\.|[^'\\\\])*)')/g;
        const setErrRe = /\\bsetError\\(\\s*"((?:\\\\.|[^"\\\\])*)"/g;
        const returnStrRe = /return\\s+"((?:\\\\.|[^"\\\\])*)"/g;
        for (const src of [m4bSrc, vmSrc]) {{
          let m;
          while ((m = callRe.exec(src)) !== null) {{
            needed.add((m[1] !== undefined ? m[1] : m[2]).replace(/\\\\"/g, '"').replace(/\\\\'/g, "'"));
          }}
        }}
        let em;
        while ((em = setErrRe.exec(m4bSrc)) !== null) {{
          if (em[1]) needed.add(em[1]);
        }}
        while ((em = returnStrRe.exec(m4bSrc)) !== null) {{
          if (em[1]) needed.add(em[1]);
        }}
        const missingWs = Array.from(needed).filter((k) => !allCatalogs.has(k, "en"));
        assert.deepEqual(missingWs, [], "Missing EN translations across Studio catalogs");
        workspace.dispose();
        allCatalogs.dispose();
        console.log("M4B_I18N_OK", ssrKeys.length, needed.size);
        """
    )
    proc = run_frontend_esm(script, json.dumps(all_ssr_keys, ensure_ascii=False), loader="js")
    assert "M4B_I18N_OK" in proc.stdout


def test_m4b_export_url_cover_and_download_guards() -> None:
    script = textwrap.dedent(
        """
        import assert from "node:assert/strict";
        import {
          MAX_M4B_COVER_BYTES,
          buildM4bExportUrl,
          resolveSafeM4bDownloadUrl,
          validateM4bCoverFile,
        } from "./frontend/src/features/studio/m4bExport.js";

        assert.equal(MAX_M4B_COVER_BYTES, 5 * 1024 * 1024);

        // 1. Pinned scope params from merged download URL (download=1 excluded)
        assert.equal(
          buildM4bExportUrl(
            "proj-1",
            "/api/projects/proj-1/audio/merged?volume_id=2&download=1&language=en&run=3&rev=rev-9",
          ),
          "/api/projects/proj-1/audio/m4b?volume_id=2&language=en&run=3&rev=rev-9",
        );
        assert.equal(
          buildM4bExportUrl(
            "my book",
            "https://127.0.0.1:8000/api/projects/my%20book/audio/merged?volume_id=all&download=1&language=vi&run=1&rev=wb-1",
          ),
          "/api/projects/my%20book/audio/m4b?volume_id=all&language=vi&run=1&rev=wb-1",
        );

        // 2. Cover validation: JPEG/PNG <= 5 MiB only
        assert.equal(validateM4bCoverFile(null), null);
        assert.equal(validateM4bCoverFile({ name: "cover.jpg", type: "image/jpeg", size: 1024 }), null);
        assert.equal(validateM4bCoverFile({ name: "cover.PNG", type: "image/png", size: MAX_M4B_COVER_BYTES }), null);
        assert.ok(validateM4bCoverFile({ name: "empty.png", type: "image/png", size: 0 }));
        assert.ok(validateM4bCoverFile({ name: "big.jpg", type: "image/jpeg", size: MAX_M4B_COVER_BYTES + 1 }));
        assert.ok(validateM4bCoverFile({ name: "cover.webp", type: "image/webp", size: 1024 }));
        assert.ok(validateM4bCoverFile({ name: "fake.png", type: "text/plain", size: 100 }));
        assert.ok(validateM4bCoverFile({ name: "noext", type: "", size: 100 }));

        // 3. Same-origin + project-scoped GET download URL guard
        const base = "http://127.0.0.1:8765/studio";
        assert.equal(
          resolveSafeM4bDownloadUrl("/api/projects/proj-1/audio/m4b?volume_id=all&rev=r1", "proj-1", base),
          "http://127.0.0.1:8765/api/projects/proj-1/audio/m4b?volume_id=all&rev=r1",
        );
        assert.equal(
          resolveSafeM4bDownloadUrl("http://127.0.0.1:8765/api/projects/proj-1/audio/m4b/file?token=abc", "proj-1", base),
          "http://127.0.0.1:8765/api/projects/proj-1/audio/m4b/file?token=abc",
        );
        assert.equal(resolveSafeM4bDownloadUrl("https://evil.example/api/projects/proj-1/audio/m4b", "proj-1", base), null);
        assert.equal(resolveSafeM4bDownloadUrl("//evil.example/api/projects/proj-1/audio/m4b", "proj-1", base), null);
        assert.equal(resolveSafeM4bDownloadUrl("javascript:alert(1)", "proj-1", base), null);
        assert.equal(resolveSafeM4bDownloadUrl("data:text/plain,hi", "proj-1", base), null);
        assert.equal(resolveSafeM4bDownloadUrl("/api/projects/other-proj/audio/m4b", "proj-1", base), null);
        assert.equal(resolveSafeM4bDownloadUrl("/api/projects/proj-1/settings", "proj-1", base), null);
        assert.equal(resolveSafeM4bDownloadUrl("/api/projects/proj-1/audio/../../settings", "proj-1", base), null);
        console.log("M4B_GUARDS_OK");
        """
    )
    proc = run_frontend_esm(script, loader="js")
    assert "M4B_GUARDS_OK" in proc.stdout


def test_m4b_export_default_title_follows_pinned_scope() -> None:
    script = textwrap.dedent(
        """
        import assert from "node:assert/strict";
        import { resolveM4bDefaultTitle } from "./frontend/src/features/studio/m4bExport.js";

        const detail = {
          title: "  Project title  ",
          selected_volume_id: 2,
          volumes: [
            { id: 1, title: "Renamed volume one", m4b_title: "  侠客行（上）  " },
            { id: 2, title: "Renamed volume two", m4b_title: "侠客行（下）" },
          ],
        };
        const mergedUrl = (scope) => `/api/projects/p1/audio/merged?volume_id=${scope}&run=2&rev=r1`;

        // Whole-book fallback follows the URL, even while volume 2 is selected.
        assert.equal(resolveM4bDefaultTitle(detail, mergedUrl("all")), "侠客行（上）");
        assert.equal(resolveM4bDefaultTitle(detail, mergedUrl(2)), "侠客行（下）");
        assert.equal(resolveM4bDefaultTitle({ ...detail, selected_volume_id: null }, mergedUrl(2)), "侠客行（下）");
        assert.equal(resolveM4bDefaultTitle({ ...detail, selected_volume_id: 2 }, mergedUrl(1)), "侠客行（上）");

        // Missing EPUB metadata falls back to the project, never a renamed volume
        // or a later volume's EPUB title.
        for (const firstTitle of [undefined, null, "", "   "]) {
          const missingFirst = { ...detail, volumes: [{ id: 1, title: "Renamed volume one", m4b_title: firstTitle }, detail.volumes[1]] };
          assert.equal(resolveM4bDefaultTitle(missingFirst, mergedUrl("all")), "Project title");
          assert.equal(resolveM4bDefaultTitle(missingFirst, mergedUrl(1)), "Project title");
          assert.equal(resolveM4bDefaultTitle(missingFirst, mergedUrl(2)), "侠客行（下）");
        }
        assert.equal(resolveM4bDefaultTitle(detail, mergedUrl(99)), "Project title");
        assert.equal(resolveM4bDefaultTitle(detail, "/api/projects/p1/audio/merged"), "Project title");
        assert.equal(resolveM4bDefaultTitle(detail, "http://[invalid"), "Project title");
        assert.equal(resolveM4bDefaultTitle({ title: "Legacy project" }, mergedUrl("all")), "Legacy project");
        assert.equal(resolveM4bDefaultTitle({ ...detail, volumes: [] }, mergedUrl("all")), "Project title");
        assert.equal(resolveM4bDefaultTitle(null, mergedUrl("all")), "");
        console.log("M4B_DEFAULT_TITLE_OK");
        """
    )
    proc = run_frontend_esm(script, loader="js")
    assert "M4B_DEFAULT_TITLE_OK" in proc.stdout


def test_m4b_export_output_visibility_and_scope_fallback() -> None:
    script = textwrap.dedent(
        """
        import assert from "node:assert/strict";
        import { createI18n } from "./frontend/src/i18n/index.jsx";
        import { createOutputModule } from "./frontend/src/features/studio/output.js";
        import { deriveMergedActionsViewModel, derivePreviousExportViewModel } from "./frontend/src/features/studio/presentation/viewModels.js";

        const i18n = createI18n({ window: null, document: null, storage: null, prepaint: false, exposeGlobal: false });
        const outputMod = createOutputModule({
          services: {},
          state: { selectedProjectId: "proj-1", selectedVolumeId: 2, disposed: false },
          els: {},
          actions: {
            getDetailEdition: (d) => d?.edition || null,
            getEditionLanguage: (d) => d?.edition?.language || "",
            getEditionLanguageLabel: (code) => (code === "en" ? i18n.t("Tiếng Anh (Mỹ)") : i18n.t("Tiếng Việt")),
          },
          core: {
            t: i18n.t,
            uiLocale: () => i18n.locale,
            describeScope: (_d, vid) => i18n.t("Tập {id}", { id: vid }),
          },
        });

        // 1. Volume 2 falls back to whole_book MP3 -> M4B uses exact same fallback
        const fallbackDetail = {
          id: "proj-1",
          selected_volume_id: 2,
          edition: { language: "vi" },
          merged_audio: {
            available: false,
            all_scope_available: true,
            whole_book: {
              available: true,
              stream_url: "/api/projects/proj-1/audio/merged?volume_id=all&language=vi&run=1&rev=wb1",
              download_url: "/api/projects/proj-1/audio/merged?volume_id=all&download=1&language=vi&run=1&rev=wb1",
              scope_label: "Toàn bộ truyện",
              audio_revision: "wb1",
            },
          },
        };
        const wbDesc = outputMod.resolveMergedAudioDescriptor(fallbackDetail);
        assert.equal(wbDesc.isWholeBookFallback, true);
        assert.equal(wbDesc.scope, "all");
        const wbVm = deriveMergedActionsViewModel({ detail: fallbackDetail, mergedDesc: wbDesc }, { t: i18n.t });
        assert.equal(wbVm.downloadHidden, false);
        assert.equal(wbVm.m4bHidden, false);
        assert.equal(wbVm.m4bText, "Xuất M4B · Tiếng Việt (Toàn bộ truyện)");
        assert.equal(wbVm.m4bDataset.mergedScope, "all");
        assert.equal(wbVm.m4bDataset.audioRevision, "wb1");

        // Switch to EN -> localized label updates
        i18n.setLocale("en", { persist: false });
        const wbDescEn = outputMod.resolveMergedAudioDescriptor(fallbackDetail);
        const wbVmEn = deriveMergedActionsViewModel({ detail: fallbackDetail, mergedDesc: wbDescEn, m4bBusy: true }, { t: i18n.t });
        assert.equal(wbVmEn.m4bText, "Export M4B · Vietnamese (Entire book)");
        assert.equal(wbVmEn.m4bDisabled, true);

        // 2. Previous export ONLY (no current merged MP3) -> M4B hidden & previousExport untouched
        const prevOnlyDetail = {
          id: "proj-1",
          selected_volume_id: 1,
          edition: { language: "vi" },
          merged_audio: { available: false, all_scope_available: false },
          previous_export: {
            available: true,
            download_url: "/api/projects/proj-1/audio/merged/previous?volume_id=1&download=1",
            stream_url: "/api/projects/proj-1/audio/merged/previous?volume_id=1",
          },
        };
        assert.equal(outputMod.resolveMergedAudioDescriptor(prevOnlyDetail), null);
        const prevOnlyVm = deriveMergedActionsViewModel({ detail: prevOnlyDetail, mergedDesc: null }, { t: i18n.t });
        assert.equal(prevOnlyVm.downloadHidden, true);
        assert.equal(prevOnlyVm.m4bHidden, true);
        const prevVm = derivePreviousExportViewModel(
          {
            detail: prevOnlyDetail,
            prevDesc: {
              downloadUrl: prevOnlyDetail.previous_export.download_url,
              streamUrl: prevOnlyDetail.previous_export.stream_url,
              language: "vi",
              languageLabel: "Vietnamese",
              filename: "prev.mp3",
            },
          },
          { t: i18n.t },
        );
        assert.equal(prevVm.hidden, false);
        assert.equal(prevVm.downloadHidden, false);

        // 3. Stream-only merged_audio without download_url -> M4B stays hidden alongside download
        const streamOnlyDetail = {
          id: "proj-1",
          selected_volume_id: 1,
          merged_audio: {
            available: true,
            stream_url: "/api/projects/proj-1/audio/merged?volume_id=1",
            download_url: null,
          },
        };
        const streamOnlyDesc = outputMod.resolveMergedAudioDescriptor(streamOnlyDetail);
        const streamOnlyVm = deriveMergedActionsViewModel({ detail: streamOnlyDetail, mergedDesc: streamOnlyDesc }, { t: i18n.t });
        assert.equal(streamOnlyVm.downloadHidden, true);
        assert.equal(streamOnlyVm.m4bHidden, true);

        i18n.dispose();
        console.log("M4B_VIEWMODEL_OK");
        """
    )
    proc = run_frontend_esm(script, loader="js")
    assert "M4B_VIEWMODEL_OK" in proc.stdout


def test_m4b_export_dialog_browser_e2e_flow(tmp_path: Path) -> None:
    ssr_html = _render_ssr_shell_html()
    body_html = f'<div id="studio-app-root" data-studio-app="studio">{ssr_html}</div>'

    test_script = textwrap.dedent(
        """
        const { assert, mountStudioApp, byId, flushPromises } = window.__studioTest;

        function makeDetail({
          volumeId = 1,
          lang = "vi",
          mergedAvailable = true,
          wholeBookAvailable = true,
          rev = "rev-1",
          wbRev = "wb-1",
        } = {}) {
          const mergedDl = `/api/projects/proj-1/audio/merged?volume_id=${volumeId}&download=1&language=${lang}&run=2&rev=${rev}`;
          const wbDl = `/api/projects/proj-1/audio/merged?volume_id=all&download=1&language=${lang}&run=2&rev=${wbRev}`;
          return {
            id: "proj-1",
            title: "Kiếm Khách Hành",
            active_run_number: 2,
            selected_volume_id: volumeId,
            supports_pipeline: true,
            edition: {
              language: lang,
              language_label: lang === "en" ? "English (US)" : "Tiếng Việt",
              source_language: "zh",
              source_confirmed: true,
              available_languages: ["vi", "en"],
            },
            volumes: [
              { id: 1, title: "Quyển Nhất", m4b_title: "侠客行（上）" },
              { id: 2, title: "Quyển Nhị", m4b_title: "侠客行（下）" },
            ],
            chapters: [
              { id: 101, index: 1, volume_id: 1, title: "Chương 1", included: true, word_count: 100, duration_ms: 1000, audio_ready: true },
            ],
            phases: [
              { id: "analyze", index: 1, label: "1. Phân tích", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
              { id: "translate", index: 2, label: "2. Dịch", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
              { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
              { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
              { id: "merge_export", index: 5, label: "5. Ghép", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
            ],
            next_phase: null,
            stats: { included_chapters: 1, current_audio_chapters: 1, chapter_audio_chapters: 1, merged_only_chapters: 0 },
            audio_folder: { available: true, mp3_count: 1 },
            merged_audio: {
              available: mergedAvailable,
              language: lang,
              filename: "merged.mp3",
              audio_revision: mergedAvailable ? rev : "",
              stream_url: mergedAvailable ? mergedDl.replace("&download=1", "") : null,
              download_url: mergedAvailable ? mergedDl : null,
              scope_label: `Tập ${volumeId}: Quyển Nhất`,
              all_scope_available: wholeBookAvailable,
              whole_book: wholeBookAvailable
                ? {
                    available: true,
                    language: lang,
                    filename: "all.mp3",
                    audio_revision: wbRev,
                    stream_url: wbDl.replace("&download=1", ""),
                    download_url: wbDl,
                    scope_label: "Toàn bộ truyện",
                  }
                : null,
            },
            job: { active: false, status: "completed" },
          };
        }

        let currentDetail = makeDetail({ volumeId: 2, mergedAvailable: false, wholeBookAvailable: true, wbRev: "wb-42" });
        const m4bPosts = [];
        let nextM4bBehavior = "ok";

        const fakeFetch = async (url, init = {}) => {
          const pathOnly = String(url).split("?")[0];
          const method = String(init.method || "GET").toUpperCase();
          if (pathOnly === "/api/status") {
            return new Response(JSON.stringify({ readiness: { all_configured: true, all_verified: true }, max_upload_mb: 100 }), {
              status: 200,
              headers: { "Content-Type": "application/json" },
            });
          }
          if (pathOnly === "/api/projects") {
            return new Response(JSON.stringify({ projects: [{ id: "proj-1", title: "Kiếm Khách Hành", job_active: false }] }), {
              status: 200,
              headers: { "Content-Type": "application/json" },
            });
          }
          if (pathOnly === "/api/projects/proj-1") {
            return new Response(JSON.stringify(currentDetail), {
              status: 200,
              headers: { "Content-Type": "application/json" },
            });
          }
          if (pathOnly === "/api/projects/proj-1/voices") {
            return new Response(JSON.stringify({ engine: "vieneu", roles: [], catalog_loaded: true, catalog_voices: [] }), {
              status: 200,
              headers: { "Content-Type": "application/json" },
            });
          }
          if (pathOnly === "/api/projects/proj-1/runs") {
            return new Response(JSON.stringify({ runs: [{ run_number: 2, is_main: true, is_active: true }] }), {
              status: 200,
              headers: { "Content-Type": "application/json" },
            });
          }
          if (pathOnly === "/api/projects/proj-1/audio/m4b" && method === "POST") {
            const headers = init.headers || {};
            const body = init.body;
            assert.ok(body instanceof FormData, "Expected FormData multipart body");
            const cover = body.get("cover");
            m4bPosts.push({
              url: String(url),
              csrf: headers["X-CSRF-Token"] || "",
              locale: headers["X-Studio-Locale"] || "",
              title: body.get("title"),
              author: body.get("author"),
              narrator: body.get("narrator"),
              coverName: cover ? cover.name : null,
              coverSize: cover ? cover.size : null,
            });
            if (nextM4bBehavior === "busy_then_ok") {
              await new Promise((r) => setTimeout(r, 120));
              return new Response(JSON.stringify({ download_url: "/api/projects/proj-1/audio/m4b/file?rev=wb-42" }), {
                status: 200,
                headers: { "Content-Type": "application/json" },
              });
            }
            if (nextM4bBehavior === "stale_409") {
              currentDetail = makeDetail({ volumeId: 2, mergedAvailable: false, wholeBookAvailable: true, wbRev: "wb-99" });
              return new Response(JSON.stringify({ error: "Bản MP3 gộp đã thay đổi.", code: "stale_revision" }), {
                status: 409,
                headers: { "Content-Type": "application/json" },
              });
            }
            return new Response(JSON.stringify({ download_url: "/api/projects/proj-1/audio/m4b/file?rev=wb-42" }), {
              status: 200,
              headers: { "Content-Type": "application/json" },
            });
          }
          return new Response(JSON.stringify({ error: "Unexpected request: " + url }), { status: 404 });
        };

        const nativeClicks = [];
        const origCreateElement = document.createElement.bind(document);
        document.createElement = function patchedCreateElement(tag, options) {
          const el = origCreateElement(tag, options);
          if (String(tag).toLowerCase() === "a") {
            const origClick = el.click.bind(el);
            el.click = function () {
              nativeClicks.push({
                href: el.getAttribute("href"),
                resolvedHref: el.href,
                hasDownload: el.hasAttribute("download"),
              });
              // Prevent actual navigation in harness
            };
            el._origClick = origClick;
          }
          return el;
        };

        const container = byId("studio-app-root");
        const env = mountStudioApp(container, {
          includeShell: true,
          hydrate: true,
          fetch: fakeFetch,
          csrfToken: "csrf-m4b-token",
        });
        await env.start();
        await flushPromises();
        await new Promise((r) => setTimeout(r, 40));

        // 1. Fallback button visible alongside merged MP3 download
        const m4bBtn = byId("export-m4b-btn");
        const mergedLink = byId("download-merged-link");
        assert.ok(m4bBtn && !m4bBtn.hidden, "M4B button should be visible for whole-book fallback");
        assert.ok(mergedLink && !mergedLink.hidden, "Merged MP3 link should be visible");
        assert.ok(m4bBtn.textContent.includes("Xuất M4B"), "Button should have localized VI label");

        // 2. Open dialog, check default title & focus, test validation, Escape & focus return
        m4bBtn.focus();
        m4bBtn.click();
        await flushPromises();
        const dialog = byId("m4b-export-dialog");
        const titleInput = byId("m4b-title-input");
        const authorInput = byId("m4b-author-input");
        const narratorInput = byId("m4b-narrator-input");
        const coverInput = byId("m4b-cover-input");
        const feedback = byId("m4b-export-feedback");
        assert.equal(dialog.open, true);
        assert.equal(document.activeElement, titleInput);
        assert.equal(titleInput.value, "侠客行（上）", "Whole-book fallback must use the first EPUB title");
        assert.equal(titleInput.required, false, "Empty title should use the server default");
        assert.equal(titleInput.getAttribute("aria-describedby"), "m4b-title-hint");
        assert.ok(byId("m4b-title-hint").textContent.includes("nếu không có, dùng tên dự án"));
        assert.ok(byId("m4b-cover-hint").textContent.includes("Tự dùng bìa EPUB nếu có"));
        assert.ok(byId("m4b-export-scope").textContent.includes("Toàn bộ truyện"));

        // Oversized cover (>5 MiB) blocks submit and clears cleanly
        titleInput.value = "Kiếm Khách Hành (Special)";
        const dtBig = new DataTransfer();
        dtBig.items.add(new File([new Uint8Array(5 * 1024 * 1024 + 10)], "big.png", { type: "image/png" }));
        coverInput.files = dtBig.files;
        coverInput.dispatchEvent(new Event("change", { bubbles: true }));
        await flushPromises();
        assert.equal(byId("m4b-cover-clear-btn").hidden, false);
        byId("m4b-export-submit-btn").click();
        await flushPromises();
        assert.equal(m4bPosts.length, 0);
        assert.equal(feedback.hidden, false);

        byId("m4b-cover-clear-btn").click();
        await flushPromises();
        assert.equal(coverInput.files.length, 0);
        assert.equal(byId("m4b-cover-clear-btn").hidden, true);
        assert.equal(feedback.hidden, true);

        // Locale updates must preserve a title being edited while translating hints.
        env.services.i18n.setLocale("en", { persist: false });
        await flushPromises();
        assert.equal(titleInput.value, "Kiếm Khách Hành (Special)");
        assert.ok(byId("m4b-title-hint").textContent.includes("project name if unavailable"));
        assert.ok(byId("m4b-cover-hint").textContent.includes("Uses the EPUB cover when available"));
        assert.equal(byId("m4b-export-scope").textContent, "Export scope: Vietnamese · Entire book");
        env.services.i18n.setLocale("vi", { persist: false });
        await flushPromises();
        assert.equal(titleInput.value, "Kiếm Khách Hành (Special)");
        assert.equal(byId("m4b-export-scope").textContent, "Phạm vi xuất: Tiếng Việt · Toàn bộ truyện");

        // 3. Submit valid cover + metadata with busy guard (double-click prevented)
        const dtOk = new DataTransfer();
        dtOk.items.add(new File([new Uint8Array([0xff, 0xd8, 0xff, 0xd9])], "cover.jpg", { type: "image/jpeg" }));
        coverInput.files = dtOk.files;
        coverInput.dispatchEvent(new Event("change", { bubbles: true }));
        authorInput.value = "Kim Dung";
        narratorInput.value = "Minh Anh";
        nextM4bBehavior = "busy_then_ok";

        byId("m4b-export-submit-btn").click();
        await flushPromises();
        assert.equal(byId("m4b-export-submit-btn").disabled, true);
        assert.equal(byId("m4b-export-cancel-btn").disabled, true);
        assert.equal(byId("m4b-export-progress").hidden, false);

        // Escape while busy must be blocked
        const cancelEvt = new Event("cancel", { cancelable: true });
        dialog.dispatchEvent(cancelEvt);
        assert.equal(cancelEvt.defaultPrevented, true);
        assert.equal(dialog.open, true);

        // Second submit click while busy must be ignored
        byId("m4b-export-form").dispatchEvent(new Event("submit", { cancelable: true, bubbles: true }));
        await new Promise((r) => setTimeout(r, 170));
        await flushPromises();

        assert.equal(m4bPosts.length, 1);
        assert.equal(m4bPosts[0].url, "/api/projects/proj-1/audio/m4b?volume_id=all&language=vi&run=2&rev=wb-42");
        assert.equal(m4bPosts[0].csrf, "csrf-m4b-token");
        assert.equal(m4bPosts[0].title, "Kiếm Khách Hành (Special)");
        assert.equal(m4bPosts[0].author, "Kim Dung");
        assert.equal(m4bPosts[0].narrator, "Minh Anh");
        assert.equal(m4bPosts[0].coverName, "cover.jpg");
        assert.equal(nativeClicks.length, 1);
        assert.ok(nativeClicks[0].resolvedHref.endsWith("/api/projects/proj-1/audio/m4b/file?rev=wb-42"));
        assert.equal(nativeClicks[0].hasDownload, true);
        assert.equal(dialog.open, false);
        assert.equal(document.activeElement, m4bBtn, "Focus must return to Export M4B button after close");

        // Keep a blank title part so the multipart stays valid for server defaults.
        m4bBtn.click();
        await flushPromises();
        assert.equal(titleInput.value, "侠客行（上）");
        titleInput.value = "   ";
        titleInput.dispatchEvent(new Event("input", { bubbles: true }));
        env.services.i18n.setLocale("en", { persist: false });
        await flushPromises();
        assert.equal(titleInput.value, "   ", "Locale updates must preserve an intentionally empty title");
        nextM4bBehavior = "ok";
        byId("m4b-export-submit-btn").click();
        await flushPromises();
        assert.equal(m4bPosts.length, 2);
        assert.equal(m4bPosts[1].title, "");
        assert.equal(m4bPosts[1].coverName, null);
        assert.equal(m4bPosts[1].author, null);
        assert.equal(m4bPosts[1].narrator, null);
        assert.equal(m4bPosts[1].url, "/api/projects/proj-1/audio/m4b?volume_id=all&language=vi&run=2&rev=wb-42");
        assert.equal(dialog.open, false);

        // 4. Locale switch to EN & stale 409 guard (no auto-repost!)
        env.services.i18n.setLocale("en", { persist: false });
        await flushPromises();
        assert.ok(m4bBtn.textContent.includes("Export M4B"), "Button label should update to EN");

        m4bBtn.click();
        await flushPromises();
        assert.equal(dialog.open, true);
        assert.equal(byId("m4b-export-submit-btn").textContent, "Export M4B");

        titleInput.value = "Edited title survives refresh";
        titleInput.dispatchEvent(new Event("input", { bubbles: true }));
        nextM4bBehavior = "stale_409";
        byId("m4b-export-submit-btn").click();
        await flushPromises();
        await new Promise((r) => setTimeout(r, 40));
        assert.equal(m4bPosts.length, 3, "Should not auto-repost after 409");
        assert.equal(dialog.open, true, "Dialog stays open with stale feedback");
        assert.equal(titleInput.value, "Edited title survives refresh");
        assert.equal(feedback.hidden, false);

        // Close dialog and verify focus restores to m4bBtn
        byId("m4b-export-cancel-btn").click();
        await flushPromises();
        assert.equal(dialog.open, false);
        assert.equal(document.activeElement, m4bBtn);

        // 5. Verify mobile drawer + M4B dialog focus handling
        byId("mobile-output-btn").click();
        await flushPromises();
        assert.ok(byId("output-pane").classList.contains("is-drawer-open"), "Output drawer should open");
        m4bBtn.click();
        await flushPromises();
        assert.equal(dialog.open, true);
        assert.equal(document.activeElement, titleInput);
        byId("m4b-export-cancel-btn").click();
        await flushPromises();
        assert.equal(dialog.open, false);
        assert.equal(document.activeElement, m4bBtn, "Focus must return to Export M4B button inside open Output drawer");

        // A current volume export uses that volume's EPUB title and project fallback.
        currentDetail = makeDetail({ volumeId: 2, mergedAvailable: true });
        await env.session.actions.loadProject("proj-1", 2, { silent: true, preserveView: true });
        await flushPromises();
        m4bBtn.click();
        await flushPromises();
        assert.equal(titleInput.value, "侠客行（下）");
        byId("m4b-export-cancel-btn").click();
        await flushPromises();

        delete currentDetail.volumes[1].m4b_title;
        await env.session.actions.loadProject("proj-1", 2, { silent: true, preserveView: true });
        await flushPromises();
        m4bBtn.click();
        await flushPromises();
        assert.equal(titleInput.value, "Kiếm Khách Hành", "Legacy volumes fall back to the project title");
        byId("m4b-export-cancel-btn").click();
        await flushPromises();

        env.dispose();
        """
    )

    run_studio_browser_unit(
        session_label="m4b_export_browser_flow",
        tmp_path=tmp_path,
        viewport={"width": 375, "height": 667},
        cases=[
            {
                "name": "m4b_export_browser_flow",
                "bodyMode": "raw",
                "bodyHtml": body_html,
                "includeStylesheets": False,
                "script": test_script,
            }
        ],
    )
