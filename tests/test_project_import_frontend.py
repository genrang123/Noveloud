"""Focused frontend tests for new-book import preview, confirmation dialog, guards, i18n, and browser DOM."""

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

_IMPORT_FRONTEND_FILES = (
    FRONTEND_SRC_DIR / "app" / "StudioShell.jsx",
    FRONTEND_SRC_DIR / "features" / "studio" / "projectImport.js",
    FRONTEND_SRC_DIR / "features" / "studio" / "components" / "ProjectImportDialog.jsx",
    FRONTEND_SRC_DIR / "features" / "studio" / "components" / "ProjectDialogs.jsx",
    FRONTEND_SRC_DIR / "features" / "studio" / "state.js",
    FRONTEND_SRC_DIR / "features" / "studio" / "elements.js",
    FRONTEND_SRC_DIR / "features" / "studio" / "workspaceLoader.js",
    FRONTEND_SRC_DIR / "features" / "studio" / "createStudioSession.js",
    FRONTEND_SRC_DIR / "features" / "studio" / "localeRefresh.js",
    FRONTEND_SRC_DIR / "features" / "studio" / "events" / "shared.js",
    FRONTEND_SRC_DIR / "features" / "studio" / "events" / "uploadsAndProjects.js",
    FRONTEND_SRC_DIR / "features" / "settings" / "settings.js",
    FRONTEND_SRC_DIR / "features" / "settings" / "presentation" / "model.js",
    FRONTEND_SRC_DIR / "features" / "settings" / "presentation" / "updaters.js",
    FRONTEND_SRC_DIR / "features" / "settings" / "presentation" / "index.js",
    FRONTEND_SRC_DIR / "i18n" / "catalogs" / "shell.json",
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


def test_project_import_syntax_ssr_i18n_and_catalog_coverage() -> None:
    check_frontend_files_syntax(list(_IMPORT_FRONTEND_FILES))

    ssr_html = _render_ssr_shell_html()
    parser = _StaticI18nHtmlAuditParser()
    parser.feed(ssr_html)
    assert parser.unannotated_vi_text == [], f"Unannotated VI text in SSR shell: {parser.unannotated_vi_text}"
    assert parser.unannotated_vi_attrs == [], f"Unannotated VI attrs in SSR shell: {parser.unannotated_vi_attrs}"

    import_start = ssr_html.index('id="project-import-dialog"')
    import_end = ssr_html.index("</dialog>", import_start) + len("</dialog>")
    import_ssr_html = ssr_html[import_start:import_end]
    import_parser = _StaticI18nHtmlAuditParser()
    import_parser.feed(import_ssr_html)
    import_ssr_keys = sorted(set(import_parser.text_keys) | {val for _, _, val in import_parser.attr_keys})
    assert len(import_ssr_keys) >= 20

    import_js_path = FRONTEND_SRC_DIR / "features" / "studio" / "projectImport.js"
    import_jsx_path = FRONTEND_SRC_DIR / "features" / "studio" / "components" / "ProjectImportDialog.jsx"

    script = textwrap.dedent(
        f"""
        import assert from "node:assert/strict";
        import fs from "node:fs";
        import {{ SHELL_CATALOG, createI18n }} from "./frontend/src/i18n/index.jsx";

        const importSsrKeys = JSON.parse(__TEST_ARGS__[0]);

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
        const missingShell = importSsrKeys.filter((k) => !shell.has(k, "en"));
        assert.deepEqual(missingShell, [], "Missing EN translations in shell.json for ProjectImportDialog SSR");
        shell.setLocale("en", {{ persist: false }});
        for (const key of importSsrKeys) {{
          const translated = shell.t(key);
          assert.ok(translated && translated !== key, `Expected non-identical EN translation for SSR key: ${{key}}`);
        }}

        const importJs = fs.readFileSync({json.dumps(str(import_js_path))}, "utf8");
        const importJsx = fs.readFileSync({json.dumps(str(import_jsx_path))}, "utf8");
        const needed = new Set();
        const callRe = /\\b(?:core\\.)?(?:t|tr)\\(\\s*(?:"((?:\\\\.|[^"\\\\])*)"|'((?:\\\\.|[^'\\\\])*)')/g;
        const i18nKeyRe = /i18nKey:\\s*"((?:\\\\.|[^"\\\\])*)"/g;
        const sourceErrRe = /sourceErrorKey\\s*=\\s*[\\s\\S]*?"((?:\\\\.|[^"\\\\])*)"/g;
        for (const src of [importJs, importJsx]) {{
          let m;
          while ((m = callRe.exec(src)) !== null) {{
            needed.add((m[1] !== undefined ? m[1] : m[2]).replace(/\\\\"/g, '"').replace(/\\\\'/g, "'"));
          }}
        }}
        let km;
        while ((km = i18nKeyRe.exec(importJs)) !== null) {{
          needed.add(km[1].replace(/\\\\"/g, '"'));
        }}
        let sm;
        while ((sm = sourceErrRe.exec(importJs)) !== null) {{
          if (sm[1]) needed.add(sm[1].replace(/\\\\"/g, '"'));
        }}

        const missingAll = Array.from(needed).filter((k) => !allCatalogs.has(k, "en"));
        assert.deepEqual(missingAll, [], "Missing EN translations across catalogs for projectImport");

        // Verify shell.json placeholder parity
        const extractPlaceholders = (str) =>
          Array.from(new Set((String(str).match(/\\{{([a-zA-Z0-9_]+)\\}}/g) || []))).sort();
        for (const [k, v] of Object.entries(SHELL_CATALOG)) {{
          const expected = extractPlaceholders(k);
          if (typeof v === "string") {{
            assert.deepEqual(extractPlaceholders(v), expected, `Placeholder mismatch in shell.json for: ${{k}}`);
          }} else {{
            assert.deepEqual(extractPlaceholders(v.one), expected);
            assert.deepEqual(extractPlaceholders(v.other), expected);
          }}
        }}

        shell.dispose();
        allCatalogs.dispose();
        console.log("IMPORT_I18N_OK", importSsrKeys.length, needed.size);
        """
    )
    proc = run_frontend_esm(script, json.dumps(import_ssr_keys, ensure_ascii=False), loader="js")
    assert "IMPORT_I18N_OK" in proc.stdout


def test_project_import_pure_language_state_machine() -> None:
    script = textwrap.dedent(
        """
        import assert from "node:assert/strict";
        import { createI18n } from "./frontend/src/i18n/index.jsx";
        import {
          IMPORT_AUDIO_SAME_VALUE,
          classifyPreviewSourceLanguage,
          deriveImportSummaryDescriptor,
          formatImportFileMeta,
          isSupportedImportFilename,
          isValidImportSourceCode,
          resolveImportLanguagesState,
        } from "./frontend/src/features/studio/projectImport.js";

        assert.equal(isSupportedImportFilename("book.epub"), true);
        assert.equal(isSupportedImportFilename("BOOK.PDF"), true);
        assert.equal(isSupportedImportFilename("notes.txt"), false);
        assert.equal(isSupportedImportFilename(""), false);

        assert.equal(isValidImportSourceCode("en"), true);
        assert.equal(isValidImportSourceCode("en-GB"), true);
        assert.equal(isValidImportSourceCode("ar"), true);
        assert.equal(isValidImportSourceCode("zh-Hant"), true);
        for (const bad of ["", "other", "unknown", "und", "original", "none", "default", "123", "x"]) {
          assert.equal(isValidImportSourceCode(bad), false, `Expected invalid source code: ${bad}`);
        }

        assert.deepEqual(classifyPreviewSourceLanguage("en"), {
          detectedSourceCode: "en",
          sourceSelection: "en",
          customSourceCode: "",
        });
        assert.deepEqual(classifyPreviewSourceLanguage("JA"), {
          detectedSourceCode: "ja",
          sourceSelection: "ja",
          customSourceCode: "",
        });
        assert.deepEqual(classifyPreviewSourceLanguage("en-GB"), {
          detectedSourceCode: "en-GB",
          sourceSelection: "other",
          customSourceCode: "en-GB",
        });
        assert.deepEqual(classifyPreviewSourceLanguage(null), {
          detectedSourceCode: "",
          sourceSelection: "",
          customSourceCode: "",
        });

        // Default same-as-book follows source edits
        const rEn = resolveImportLanguagesState({ sourceSelection: "en", audioSelection: IMPORT_AUDIO_SAME_VALUE });
        assert.equal(rEn.resolvedSourceCode, "en");
        assert.equal(rEn.resolvedAudioCode, "en");
        assert.equal(rEn.mode, "original");
        assert.equal(rEn.canSubmit, true);

        const rJa = resolveImportLanguagesState({ sourceSelection: "ja", audioSelection: IMPORT_AUDIO_SAME_VALUE });
        assert.equal(rJa.resolvedSourceCode, "ja");
        assert.equal(rJa.resolvedAudioCode, "ja");
        assert.equal(rJa.mode, "original");

        // Region tag on canonical primary maps same-as-book to canonical edition while keeping concrete source code
        const rEnGb = resolveImportLanguagesState({
          sourceSelection: "other",
          customSourceCode: "en-GB",
          audioSelection: IMPORT_AUDIO_SAME_VALUE,
        });
        assert.equal(rEnGb.resolvedSourceCode, "en-GB");
        assert.equal(rEnGb.resolvedAudioCode, "en");
        assert.equal(rEnGb.mode, "original");
        assert.equal(rEnGb.canSubmit, true);

        // Explicit target does NOT follow source edits
        const rExplicit = resolveImportLanguagesState({ sourceSelection: "de", audioSelection: "vi" });
        assert.equal(rExplicit.resolvedSourceCode, "de");
        assert.equal(rExplicit.resolvedAudioCode, "vi");
        assert.equal(rExplicit.audioFollowsBook, false);
        assert.equal(rExplicit.mode, "translation");
        assert.equal(rExplicit.canSubmit, true);

        // Non-canonical 'other' source ('ar') blocks same-as-book and works when translated
        const rArSame = resolveImportLanguagesState({
          sourceSelection: "other",
          customSourceCode: "ar",
          audioSelection: IMPORT_AUDIO_SAME_VALUE,
        });
        assert.equal(rArSame.resolvedSourceCode, "ar");
        assert.equal(rArSame.resolvedAudioCode, "");
        assert.equal(rArSame.needsExplicitTarget, true);
        assert.equal(rArSame.mode, "incomplete");
        assert.equal(rArSame.canSubmit, false);

        const rArVi = resolveImportLanguagesState({
          sourceSelection: "other",
          customSourceCode: "ar",
          audioSelection: "vi",
        });
        assert.equal(rArVi.resolvedSourceCode, "ar");
        assert.equal(rArVi.resolvedAudioCode, "vi");
        assert.equal(rArVi.needsExplicitTarget, false);
        assert.equal(rArVi.mode, "translation");
        assert.equal(rArVi.canSubmit, true);

        // Localized VI + EN summaries
        const i18n = createI18n({ window: null, document: null, storage: null, prepaint: false, exposeGlobal: false });
        const sumOrigVi = deriveImportSummaryDescriptor(rJa, { sourceSelection: "ja", t: i18n.t, locale: "vi" });
        assert.equal(sumOrigVi.badgeText, "Đọc nguyên tác");
        assert.ok(sumOrigVi.summaryText.includes("4 bước"));

        const sumTransVi = deriveImportSummaryDescriptor(rArVi, { sourceSelection: "other", t: i18n.t, locale: "vi" });
        assert.equal(sumTransVi.badgeText, "Dịch và đọc");
        assert.ok(sumTransVi.summaryText.includes("5 bước"));

        i18n.setLocale("en", { persist: false });
        const sumOrigEn = deriveImportSummaryDescriptor(rJa, { sourceSelection: "ja", t: i18n.t, locale: "en" });
        assert.equal(sumOrigEn.badgeText, "Read original");
        assert.ok(sumOrigEn.summaryText.includes("Japanese"));
        const sumTransEn = deriveImportSummaryDescriptor(rArVi, { sourceSelection: "other", t: i18n.t, locale: "en" });
        assert.equal(sumTransEn.badgeText, "Translate & narrate");
        assert.ok(sumTransEn.summaryText.includes("Arabic") && sumTransEn.summaryText.includes("Vietnamese"));

        assert.equal(formatImportFileMeta("novel.epub", 2048), "EPUB · 2 KB");
        assert.equal(formatImportFileMeta("scan.pdf", 1572864), "PDF · 1,5 MB");
        i18n.dispose();
        console.log("IMPORT_PURE_OK");
        """
    )
    proc = run_frontend_esm(script, loader="js")
    assert "IMPORT_PURE_OK" in proc.stdout


def test_project_import_browser_flows(tmp_path: Path) -> None:
    ssr_html = _render_ssr_shell_html()
    body_html = f'<div id="studio-app-root" data-studio-app="studio">{ssr_html}</div>'

    test_script = textwrap.dedent(
        """
        const { assert, deferred, byId, flush } = window.__studioTest;
        const { mountStudioFixture } = window.__studioFixture;

        function makeProjectDetail(id, title, { sourceLang = "en", audioLang = "en", volumeCount = 1 } = {}) {
          const isOrig = sourceLang.split("-")[0] === audioLang.split("-")[0];
          const volumes = Array.from({ length: volumeCount }, (_, idx) => ({
            id: idx + 1,
            title: `Tập ${idx + 1}`,
          }));
          return {
            id,
            title,
            active_run_number: 1,
            selected_volume_id: 1,
            supports_pipeline: true,
            source_language: sourceLang,
            target_language: audioLang,
            edition: {
              language: audioLang,
              language_label: audioLang === "vi" ? "Tiếng Việt" : audioLang,
              source_language: sourceLang,
              source_confirmed: true,
              mode: isOrig ? "original" : "translation",
              available_languages: ["vi", "en", "zh", "ja", "ko", "fr", "de", "es", "it", "pt", "ru", "hi", "th", "id"],
            },
            volumes,
            chapters: [
              { id: 1, index: 1, volume_id: 1, title: "Chương 1", included: true, word_count: 100, duration_ms: 0 },
            ],
            phases: [
              { id: "analyze", index: 1, label: "1. Phân tích", state: "pending", done_units: 0, total_units: 1, can_run: true, blockers: [] },
              { id: "translate", index: 2, label: "2. Dịch", state: "pending", done_units: 0, total_units: 1, can_run: false, blockers: [], skipped: isOrig },
              { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "pending", done_units: 0, total_units: 1, can_run: false, blockers: [] },
              { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "pending", done_units: 0, total_units: 1, can_run: false, blockers: [] },
              { id: "merge_export", index: 5, label: "5. Ghép", state: "pending", done_units: 0, total_units: 1, can_run: false, blockers: [] },
            ],
            next_phase: "analyze",
            stats: { included_chapters: 1, current_audio_chapters: 0, chapter_audio_chapters: 0, merged_only_chapters: 0 },
            audio_folder: { available: false, mp3_count: 0 },
            merged_audio: { available: false },
            job: { active: false, status: "idle" },
          };
        }

        let projectsList = [];
        const projectDetails = new Map();
        const previewCalls = [];
        const createCalls = [];
        const appendCalls = [];
        let previewResponder = async () => ({ status: 200, body: { source_language: "en" } });
        let createResponder = async (call) => {
          const id = `proj-${createCalls.length}`;
          const det = makeProjectDetail(id, decodeURIComponent(call.fileName).replace(/\\.(epub|pdf)$/i, ""), {
            sourceLang: call.sourceLanguage,
            audioLang: call.audioLanguage,
          });
          projectDetails.set(id, det);
          projectsList = [{ id, title: det.title, job_active: false }, ...projectsList];
          return { status: 201, body: det };
        };
        let failNextProjectsList = false;
        let failNextProjectGet = false;

        const fakeFetch = async (url, init = {}) => {
          const pathOnly = String(url).split("?")[0];
          const method = String(init.method || "GET").toUpperCase();
          const headers = init.headers || {};

          if (pathOnly === "/api/status") {
            return new Response(JSON.stringify({ readiness: { all_configured: true, all_verified: true }, max_upload_mb: 100 }), {
              status: 200,
              headers: { "Content-Type": "application/json" },
            });
          }
          if (pathOnly === "/api/projects" && method === "GET") {
            if (failNextProjectsList) {
              failNextProjectsList = false;
              return new Response(JSON.stringify({ error: "Danh sách dự án tạm lỗi." }), {
                status: 500,
                headers: { "Content-Type": "application/json" },
              });
            }
            return new Response(JSON.stringify({ projects: projectsList }), {
              status: 200,
              headers: { "Content-Type": "application/json" },
            });
          }
          if (pathOnly === "/api/projects/import-preview" && method === "POST") {
            const call = {
              csrf: headers["X-CSRF-Token"] || "",
              contentType: headers["Content-Type"] || "",
              fileName: headers["X-File-Name"] || "",
              body: init.body,
              signal: init.signal,
            };
            previewCalls.push(call);
            const res = await previewResponder(call);
            return new Response(JSON.stringify(res.body), {
              status: res.status,
              headers: { "Content-Type": "application/json" },
            });
          }
          if (pathOnly === "/api/projects" && method === "POST") {
            const call = {
              csrf: headers["X-CSRF-Token"] || "",
              contentType: headers["Content-Type"] || "",
              fileName: headers["X-File-Name"] || "",
              sourceLanguage: headers["X-Source-Language"] || "",
              audioLanguage: headers["X-Audio-Language"] || "",
              body: init.body,
              signal: init.signal,
            };
            createCalls.push(call);
            const res = await createResponder(call);
            return new Response(JSON.stringify(res.body), {
              status: res.status,
              headers: { "Content-Type": "application/json" },
            });
          }
          const appendMatch = pathOnly.match(/^\\/api\\/projects\\/([^/]+)\\/volumes$/);
          if (appendMatch && method === "POST") {
            const pid = decodeURIComponent(appendMatch[1]);
            appendCalls.push({ pid, fileName: headers["X-File-Name"] || "" });
            const base = projectDetails.get(pid) || makeProjectDetail(pid, "Existing");
            const updated = makeProjectDetail(pid, base.title, {
              sourceLang: base.source_language,
              audioLang: base.target_language,
              volumeCount: (base.volumes?.length || 1) + 1,
            });
            projectDetails.set(pid, updated);
            return new Response(JSON.stringify(updated), {
              status: 201,
              headers: { "Content-Type": "application/json" },
            });
          }
          const projMatch = pathOnly.match(/^\\/api\\/projects\\/([^/]+)$/);
          if (projMatch && method === "GET") {
            const pid = decodeURIComponent(projMatch[1]);
            if (failNextProjectGet) {
              failNextProjectGet = false;
              return new Response(JSON.stringify({ error: "Không tải được chi tiết dự án." }), {
                status: 500,
                headers: { "Content-Type": "application/json" },
              });
            }
            const det = projectDetails.get(pid);
            return det
              ? new Response(JSON.stringify(det), { status: 200, headers: { "Content-Type": "application/json" } })
              : new Response(JSON.stringify({ error: "Not found" }), { status: 404 });
          }
          if (pathOnly.endsWith("/voices") || pathOnly.endsWith("/runs")) {
            const resp = pathOnly.endsWith("/voices")
              ? { engine: "vieneu", roles: [], catalog_loaded: true, catalog_voices: [] }
              : { runs: [{ run_number: 1, is_main: true, is_active: true }] };
            return new Response(JSON.stringify(resp), { status: 200, headers: { "Content-Type": "application/json" } });
          }
          return new Response(JSON.stringify({ error: "Unexpected: " + method + " " + url }), { status: 404 });
        };

        const mounted = await mountStudioFixture({
          registerControls: true,
          hydrateSakugaDefaults: false,
          services: {
            fetch: fakeFetch,
            csrfToken: "{{SECRET_import_csrf}}",
          },
        });
        await flush(8);

        const dlg = byId("project-import-dialog");
        const srcSel = byId("project-import-source-select");
        const customInp = byId("project-import-source-custom-input");
        const audioSel = byId("project-import-audio-select");
        const summaryBox = byId("project-import-summary");
        const modeBadge = byId("project-import-mode-badge");
        const summaryText = byId("project-import-summary-text");
        const submitBtn = byId("project-import-submit-btn");
        const cancelBtn = byId("project-import-cancel-btn");
        const retryBtn = byId("project-import-preview-retry-btn");
        const audioHint = byId("project-import-audio-hint");

        const chooseFileProgrammatically = (name, bytes = "book-data") => {
          const file = new File([bytes], name, {
            type: name.toLowerCase().endsWith(".pdf") ? "application/pdf" : "application/epub+zip",
          });
          const dt = new DataTransfer();
          dt.items.add(file);
          const inp = byId("import-file-input");
          inp.files = dt.files;
          inp.dispatchEvent(new Event("change", { bubbles: true }));
          return file;
        };

        // 1. Entry points: empty library CTA opens #create-dialog, dropzone rejects .txt, accepts .epub
        const emptyCta = document.querySelector("#reader-empty sakuga-button.reader-empty-action-btn");
        assert.ok(emptyCta, "Empty library CTA should render");
        emptyCta.click();
        await flush(6);
        assert.equal(byId("create-dialog").open, true);
        byId("create-dialog-cancel-btn").click();
        await flush(6);
        assert.equal(byId("create-dialog").open, false);

        // Mobile drawer entry point -> #create-project-btn -> dropzone .txt rejected & .epub accepted
        byId("rail-toggle-btn").click();
        await flush(4);
        assert.ok(byId("library-drawer").classList.contains("is-drawer-open"));
        byId("create-project-btn").click();
        await flush(6);
        assert.equal(byId("create-dialog").open, true);
        assert.equal(byId("library-drawer").classList.contains("is-drawer-open"), false);

        const txtDt = new DataTransfer();
        txtDt.items.add(new File(["bad"], "notes.txt", { type: "text/plain" }));
        const dropEvBad = new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: txtDt });
        byId("create-dropzone").dispatchEvent(dropEvBad);
        await flush(6);
        assert.equal(previewCalls.length, 0);
        assert.equal(dlg.open, false);

        const epubFile1 = new File(["epub-1"], "English Novel.epub", { type: "application/epub+zip" });
        const epubDt = new DataTransfer();
        epubDt.items.add(epubFile1);
        previewResponder = async () => ({ status: 200, body: { source_language: "en" } });
        byId("create-dropzone").dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: epubDt }));
        await flush(10);

        assert.equal(byId("create-dialog").open, false);
        assert.equal(dlg.open, true);
        assert.equal(previewCalls.length, 1);
        assert.equal(previewCalls[0].csrf, "{{SECRET_import_csrf}}");
        assert.equal(previewCalls[0].contentType, "application/octet-stream");
        assert.equal(previewCalls[0].fileName, encodeURIComponent("English Novel.epub"));
        assert.equal(srcSel.value, "en");
        assert.equal(audioSel.value, "same");
        assert.equal(modeBadge.textContent.trim(), "Đọc nguyên tác");
        assert.equal(submitBtn.disabled, false);

        // Mobile 390px layout zero horizontal overflow while dialog open
        const overflow390 = document.documentElement.scrollWidth - window.innerWidth;
        assert.ok(overflow390 <= 1, `Expected <=1px overflow at 390px, got ${overflow390}`);

        // Double-click submit protection: only 1 POST /api/projects fires
        const slowCreate = deferred();
        createResponder = async (call) => {
          await slowCreate.promise;
          const id = "proj-en";
          const det = makeProjectDetail(id, "English Novel", { sourceLang: call.sourceLanguage, audioLang: call.audioLanguage });
          projectDetails.set(id, det);
          projectsList = [{ id, title: det.title, job_active: false }, ...projectsList];
          return { status: 201, body: det };
        };
        submitBtn.click();
        submitBtn.click();
        await flush(4);
        assert.equal(createCalls.length, 1, "Double-click must only issue one POST /api/projects");
        assert.equal(cancelBtn.disabled, true, "Cancel must be disabled while POST /api/projects is committing");
        slowCreate.resolve();
        await flush(12);

        assert.equal(dlg.open, false);
        assert.equal(createCalls[0].csrf, "{{SECRET_import_csrf}}");
        assert.equal(createCalls[0].contentType, "application/octet-stream");
        assert.equal(createCalls[0].sourceLanguage, "en");
        assert.equal(createCalls[0].audioLanguage, "en");
        assert.equal(byId("project-title").textContent.includes("English Novel"), true);

        // 2. PDF preview source_language: null -> follows source edits until explicit target + live locale switch
        previewResponder = async () => ({ status: 200, body: { source_language: null } });
        createResponder = async (call) => {
          const id = "proj-pdf";
          const det = makeProjectDetail(id, "Scanned Story", { sourceLang: call.sourceLanguage, audioLang: call.audioLanguage });
          projectDetails.set(id, det);
          projectsList = [{ id, title: det.title, job_active: false }, ...projectsList];
          return { status: 201, body: det };
        };
        chooseFileProgrammatically("Scanned Story.pdf", "pdf-bytes");
        await flush(10);
        assert.equal(dlg.open, true);
        assert.equal(srcSel.value, "");
        assert.equal(audioSel.value, "same");
        assert.equal(submitBtn.disabled, true);

        srcSel.value = "ja";
        srcSel.dispatchEvent(new Event("change", { bubbles: true }));
        await flush(6);
        assert.equal(audioSel.value, "same");
        assert.equal(modeBadge.textContent.trim(), "Đọc nguyên tác");
        assert.ok(summaryText.textContent.includes("Tiếng Nhật"));
        assert.equal(submitBtn.disabled, false);

        srcSel.value = "fr";
        srcSel.dispatchEvent(new Event("change", { bubbles: true }));
        await flush(6);
        assert.equal(audioSel.value, "same");
        assert.equal(modeBadge.textContent.trim(), "Đọc nguyên tác");
        assert.ok(summaryText.textContent.includes("Tiếng Pháp"));

        // Explicit audio selection locks target even when source changes later
        audioSel.value = "vi";
        audioSel.dispatchEvent(new Event("change", { bubbles: true }));
        await flush(6);
        assert.equal(modeBadge.textContent.trim(), "Dịch và đọc");
        assert.ok(summaryText.textContent.includes("Tiếng Pháp") && summaryText.textContent.includes("Tiếng Việt"));

        srcSel.value = "de";
        srcSel.dispatchEvent(new Event("change", { bubbles: true }));
        await flush(6);
        assert.equal(audioSel.value, "vi", "Explicit target must NOT follow subsequent source edits");
        assert.equal(modeBadge.textContent.trim(), "Dịch và đọc");
        assert.ok(summaryText.textContent.includes("Tiếng Đức"));

        // Live EN locale switch preserves user selections ('de' + 'vi') and updates text
        mounted.services.i18n.setLocale("en", { persist: false });
        await flush(8);
        assert.equal(srcSel.value, "de");
        assert.equal(audioSel.value, "vi");
        assert.equal(modeBadge.textContent.trim(), "Translate & narrate");
        assert.ok(summaryText.textContent.includes("German") && summaryText.textContent.includes("Vietnamese"));
        mounted.services.i18n.setLocale("vi", { persist: false });
        await flush(6);

        submitBtn.click();
        await flush(12);
        assert.equal(createCalls.length, 2);
        assert.equal(createCalls[1].sourceLanguage, "de");
        assert.equal(createCalls[1].audioLanguage, "vi");

        // 3. Custom 'other' source ('ar') + invalid BCP47 guard + translation capability
        previewResponder = async () => ({ status: 200, body: { source_language: null } });
        chooseFileProgrammatically("ArabicBook.epub", "ar-bytes");
        await flush(10);
        srcSel.value = "other";
        srcSel.dispatchEvent(new Event("change", { bubbles: true }));
        await flush(6);
        assert.equal(customInp.hidden, false);
        assert.equal(submitBtn.disabled, true);

        customInp.value = "original";
        customInp.dispatchEvent(new Event("input", { bubbles: true }));
        await flush(6);
        assert.equal(byId("project-import-source-error").hidden, false);
        assert.equal(submitBtn.disabled, true);

        customInp.value = "ar";
        customInp.dispatchEvent(new Event("input", { bubbles: true }));
        await flush(6);
        assert.equal(byId("project-import-source-error").hidden, true);
        assert.equal(audioHint.hidden, false, "Unsupported original audio for 'ar' must explain selecting an audio language");
        assert.equal(submitBtn.disabled, true);

        audioSel.value = "en";
        audioSel.dispatchEvent(new Event("change", { bubbles: true }));
        await flush(6);
        assert.equal(audioHint.hidden, true);
        assert.equal(modeBadge.textContent.trim(), "Dịch và đọc");
        assert.equal(submitBtn.disabled, false);

        submitBtn.click();
        await flush(12);
        assert.equal(createCalls.length, 3);
        assert.equal(createCalls[2].sourceLanguage, "ar");
        assert.equal(createCalls[2].audioLanguage, "en");

        // 4. Stale preview response prevention + Cancel w/o creation (both loading and ready)
        const slowPreviewA = deferred();
        previewResponder = async () => await slowPreviewA.promise;
        const activeTitleBeforeCancel = byId("project-title").textContent;
        chooseFileProgrammatically("CancelDuringPreview.epub");
        await flush(4);
        assert.equal(dlg.open, true);
        cancelBtn.click();
        await flush(6);
        assert.equal(dlg.open, false);
        assert.equal(previewCalls[previewCalls.length - 1].signal.aborted, true, "Cancel must abort pending preview");
        assert.equal(createCalls.length, 3, "Cancel must NOT create project");
        assert.equal(byId("project-title").textContent, activeTitleBeforeCancel, "Existing open project must remain intact");

        // Late resolution of canceled preview must NOT reopen dialog
        slowPreviewA.resolve({ status: 200, body: { source_language: "ko" } });
        await flush(8);
        assert.equal(dlg.open, false);

        // Stale File A vs File B race: File A slow, File B fast -> File A resolves late and is ignored
        const slowPreviewRace = deferred();
        let raceCount = 0;
        previewResponder = async (call) => {
          raceCount += 1;
          if (decodeURIComponent(call.fileName) === "FirstSlow.epub") {
            return await slowPreviewRace.promise;
          }
          return { status: 200, body: { source_language: "ja" } };
        };
        chooseFileProgrammatically("FirstSlow.epub");
        await flush(4);
        chooseFileProgrammatically("SecondFast.epub");
        await flush(8);
        assert.equal(byId("project-import-file-name").textContent, "SecondFast.epub");
        assert.equal(srcSel.value, "ja");
        slowPreviewRace.resolve({ status: 200, body: { source_language: "fr" } });
        await flush(8);
        assert.equal(byId("project-import-file-name").textContent, "SecondFast.epub");
        assert.equal(srcSel.value, "ja", "Stale File A response must never overwrite File B");

        // Cancel File B via Escape (<dialog> cancel event) without creation
        dlg.dispatchEvent(new Event("cancel", { cancelable: true }));
        await flush(6);
        assert.equal(dlg.open, false);
        assert.equal(createCalls.length, 3);
        assert.equal(byId("project-title").textContent, activeTitleBeforeCancel, "Escape cancel must preserve open project");

        // 5. Retry protection:
        // 5a) Preview error -> Retry preview (double-click only fires once) -> succeeds
        let failPreviewOnce = true;
        const slowRetryPreview = deferred();
        previewResponder = async () => {
          if (failPreviewOnce) {
            failPreviewOnce = false;
            return { status: 500, body: { error: "Preview lỗi tạm thời." } };
          }
          await slowRetryPreview.promise;
          return { status: 200, body: { source_language: "ko" } };
        };
        chooseFileProgrammatically("RetryFlow.epub");
        await flush(10);
        assert.equal(dlg.open, true);
        assert.equal(byId("project-import-preview-error-box").hidden, false);
        assert.equal(submitBtn.disabled, true);

        // Verify 'Choose another file...' button triggers #import-file-input.click()
        let chooseAnotherClicks = 0;
        const impInput = byId("import-file-input");
        const origImpClick = impInput.click.bind(impInput);
        impInput.click = () => { chooseAnotherClicks += 1; };
        byId("project-import-choose-another-btn").click();
        assert.equal(chooseAnotherClicks, 1);
        impInput.click = origImpClick;

        const previewsBeforeRetry = previewCalls.length;
        retryBtn.click();
        retryBtn.click();
        await flush(4);
        assert.equal(previewCalls.length, previewsBeforeRetry + 1, "Double-clicking retry must only send 1 preview request");
        slowRetryPreview.resolve();
        await flush(10);
        assert.equal(byId("project-import-preview-error-box").hidden, true);
        assert.equal(srcSel.value, "ko");
        assert.equal(submitBtn.disabled, false);

        // 5b) Submit failure -> dialog stays open with selections intact & retries cleanly
        audioSel.value = "vi";
        audioSel.dispatchEvent(new Event("change", { bubbles: true }));
        await flush(4);
        let failSubmitOnce = true;
        createResponder = async (call) => {
          if (failSubmitOnce) {
            failSubmitOnce = false;
            return { status: 500, body: { error: "Lỗi máy chủ tạm thời." } };
          }
          const id = "proj-ko-vi";
          const det = makeProjectDetail(id, "RetryFlow", { sourceLang: call.sourceLanguage, audioLang: call.audioLanguage });
          projectDetails.set(id, det);
          projectsList = [{ id, title: det.title, job_active: false }, ...projectsList];
          return { status: 201, body: det };
        };
        submitBtn.click();
        await flush(10);
        assert.equal(dlg.open, true, "Failed POST /api/projects must keep dialog open for retry");
        assert.equal(byId("project-import-submit-error").hidden, false);
        assert.equal(srcSel.value, "ko");
        assert.equal(audioSel.value, "vi");
        assert.equal(submitBtn.disabled, false);

        submitBtn.click();
        await flush(12);
        assert.equal(dlg.open, false);
        assert.equal(createCalls.length, 5);
        assert.equal(createCalls[4].sourceLanguage, "ko");
        assert.equal(createCalls[4].audioLanguage, "vi");

        // 5c) Post-create refresh & loadProject failure -> dialog closes/consumes immediately (no duplicate retry!), project tile still reopenable
        previewResponder = async () => ({ status: 200, body: { source_language: "en" } });
        chooseFileProgrammatically("AfterCreateRefreshFails.epub");
        await flush(10);
        failNextProjectsList = true;
        failNextProjectGet = true;
        createResponder = async (call) => {
          const id = "proj-refresh-fail";
          const det = makeProjectDetail(id, "AfterCreateRefreshFails", { sourceLang: call.sourceLanguage, audioLang: call.audioLanguage });
          projectDetails.set(id, det);
          projectsList = [{ id, title: det.title, job_active: false }, ...projectsList];
          return { status: 201, body: det };
        };
        const createsBeforeNavFail = createCalls.length;
        submitBtn.click();
        await flush(12);
        assert.equal(createCalls.length, createsBeforeNavFail + 1);
        assert.equal(dlg.open, false, "Dialog must close immediately once POST /api/projects succeeds even if refresh/load fails");
        assert.equal(mounted.session.state.pendingImport, null);
        assert.equal(mounted.session.state.busyUpload, false);
        const createdTile = Array.from(document.querySelectorAll("#project-list .rail-project-tile")).find(
          (el) => el.dataset.projectId === "proj-refresh-fail",
        );
        assert.ok(createdTile, "Newly created project tile must still appear in project rail for reopening");
        createdTile.click();
        await flush(10);
        assert.equal(byId("project-title").textContent.includes("AfterCreateRefreshFails"), true);

        // 6. Append-volume stays intact (no import-preview, no project-import-dialog)
        const previewBeforeAppend = previewCalls.length;
        const appendFile = new File(["vol2"], "Vol2.epub", { type: "application/epub+zip" });
        const appendDt = new DataTransfer();
        appendDt.items.add(appendFile);
        const appendInp = byId("append-file-input");
        appendInp.files = appendDt.files;
        appendInp.dispatchEvent(new Event("change", { bubbles: true }));
        await flush(12);
        assert.equal(previewCalls.length, previewBeforeAppend, "Append-volume must NOT call import-preview");
        assert.equal(dlg.open, false, "Append-volume must NOT open project-import-dialog");
        assert.equal(appendCalls.length, 1);

        mounted.dispose();
        """
    )

    run_studio_browser_unit(
        session_label="project_import_browser_flows",
        tmp_path=tmp_path,
        viewport={"width": 390, "height": 844},
        cases=[
            {
                "name": "project_import_browser_flows",
                "bodyMode": "raw",
                "bodyHtml": body_html,
                "includeStylesheets": True,
                "hydrateSakugaDefaults": False,
                "testJs": test_script,
            }
        ],
    )
