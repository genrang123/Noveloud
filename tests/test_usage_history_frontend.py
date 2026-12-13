"""Focused frontend tests for Settings Overview per-run usage history and comparison UI."""

from __future__ import annotations

import json
import textwrap

import pytest

from _frontend_esm_support import (
    FRONTEND_SRC_DIR,
    check_frontend_files_syntax,
    run_frontend_esm,
)
from _studio_browser_harness import run_studio_browser_unit
from test_studio_i18n_core import _StaticI18nHtmlAuditParser  # pyright: ignore[reportPrivateUsage]

_USAGE_HISTORY_FILES = (
    FRONTEND_SRC_DIR / "features" / "settings" / "components" / "SettingsOverviewPanel.jsx",
    FRONTEND_SRC_DIR / "features" / "settings" / "components" / "SettingsUsageHistory.jsx",
    FRONTEND_SRC_DIR / "i18n" / "catalogs" / "settings.json",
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


def test_usage_history_syntax_ssr_and_i18n() -> None:
    check_frontend_files_syntax(list(_USAGE_HISTORY_FILES))

    ssr_html = _render_ssr_shell_html()
    parser = _StaticI18nHtmlAuditParser()
    parser.feed(ssr_html)
    assert parser.unannotated_vi_text == [], f"Unannotated VI text in SSR shell: {parser.unannotated_vi_text}"
    assert parser.unannotated_vi_attrs == [], f"Unannotated VI attrs in SSR shell: {parser.unannotated_vi_attrs}"
    assert "Lịch sử từng lần chạy" in parser.text_keys

    all_ssr_keys = sorted(set(parser.text_keys) | {val for _, _, val in parser.attr_keys})
    panel_path = FRONTEND_SRC_DIR / "features" / "settings" / "components" / "SettingsOverviewPanel.jsx"
    history_path = FRONTEND_SRC_DIR / "features" / "settings" / "components" / "SettingsUsageHistory.jsx"

    script = textwrap.dedent(
        f"""
        import assert from "node:assert/strict";
        import fs from "node:fs";
        import {{
          SETTINGS_CATALOG,
          SHELL_CATALOG,
          createI18n,
        }} from "./frontend/src/i18n/index.jsx";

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
        assert.equal(shell.t("Lịch sử từng lần chạy"), "Per-run usage history");
        shell.dispose();

        const phRe = /\\{{([a-zA-Z0-9_]+)\\}}/g;
        const phOf = (s) => [...new Set([...String(s).matchAll(phRe)].map((m) => m[1]))].sort().join(",");
        for (const [k, v] of Object.entries(SETTINGS_CATALOG)) {{
          const expected = phOf(k);
          if (typeof v === "string") {{
            assert.equal(phOf(v), expected, `Placeholder mismatch for "${{k}}"`);
          }} else {{
            assert.equal(phOf(v.one), expected, `Placeholder mismatch (.one) for "${{k}}"`);
            assert.equal(phOf(v.other), expected, `Placeholder mismatch (.other) for "${{k}}"`);
          }}
        }}

        const src =
          fs.readFileSync({json.dumps(str(panel_path))}, "utf8") +
          "\\n" +
          fs.readFileSync({json.dumps(str(history_path))}, "utf8");
        const usedKeys = new Set();
        for (const m of src.matchAll(/\\bt\\(\\s*"((?:\\\\.|[^"\\\\])*)"/g)) {{
          usedKeys.add(m[1].replace(/\\\\"/g, '"'));
        }}
        for (const mapName of ["PHASE_LABEL_KEYS", "RUN_STATUS_META", "ATTEMPT_STATUS_META", "MODE_LABEL_KEYS"]) {{
          const block = src.match(new RegExp(mapName + " = Object\\\\.freeze\\\\(([\\\\s\\\\S]*?)\\\\);"));
          assert.ok(block, `Missing map ${{mapName}}`);
          for (const sm of block[1].matchAll(/(?:key:\\s*|:\\s*)"([^"]+)"/g)) {{
            const candidate = sm[1];
            if (!candidate.startsWith("state-pill")) usedKeys.add(candidate);
          }}
        }}

        // Conditional view labels also need coverage; the simple t("literal") scan misses them.
        for (const key of [
          "Lần sản xuất", "Từng lần chạy", "Xem lịch sử theo", "Lần sản xuất #{{id}}",
          "Lịch sử chưa phân nhóm", "{{count}} lần thực thi", "Tổng {{count}} lần sản xuất",
          "Gộp khởi chạy, tiếp tục và thử lại trong cùng lần sản xuất. Chạy lại tạo lần sản xuất mới.",
          "Xem riêng từng lần chạy, kể cả lượt thử kết nối AI.",
          "Các lần chạy được xếp từ cũ đến mới. Tổng token bao gồm cả các lần tiếp tục và thử lại.",
          "Xem chi tiết lần thực thi", "Chọn lần chạy để xem các bước và yêu cầu",
          "Đối chiếu với lần sản xuất", "Đối chiếu hai lần sản xuất theo từng bước",
          "Lần sản xuất A", "Lần sản xuất B", "Chạy lại toàn bộ", "Chạy lại từ bước đã chọn",
          "Chưa có lần sản xuất nào được ghi nhận.", "Danh sách lần sản xuất gần đây",
        ]) usedKeys.add(key);
        const missingKeys = [...usedKeys].filter((k) => !(k in SETTINGS_CATALOG) && !(k in SHELL_CATALOG));
        assert.deepEqual(missingKeys, [], `Missing keys in settings.json / shell.json: ${{JSON.stringify(missingKeys)}}`);

        allCatalogs.setLocale("en", {{ persist: false }});
        for (const k of usedKeys) {{
          if (k === "Cache") continue;
          const translated = allCatalogs.t(k, {{ count: 2, id: 1, run: 1, index: 1, total: 2, unit: 1, phase: "analyze", value: "10" }});
          assert.ok(translated && translated !== k, `Expected EN translation for: ${{k}}`);
        }}
        allCatalogs.dispose();
        console.log("USAGE_HISTORY_I18N_OK", usedKeys.size);
        """
    )
    proc = run_frontend_esm(script, json.dumps(all_ssr_keys, ensure_ascii=False), loader="js")
    assert "USAGE_HISTORY_I18N_OK" in proc.stdout


@pytest.mark.parametrize("viewport", [{"width": 1280, "height": 900}, {"width": 390, "height": 844}])
def test_usage_history_browser_interactions_and_compare(viewport: dict[str, int]) -> None:
    browser_script = textwrap.dedent(
        """
        const {
          assert,
          byId,
          flushPromises,
          mountStudioApp,
        } = window.__STUDIO_UNIT__;

        const requestedUrls = [];
        let page1Runs = [
          {
            job_id: "job-alpha-001",
            project_id: "proj-1",
            project_title: "Tiên Nghịch",
            run_number: 2,
            volume_id: 3,
            chapter_id: 12,
            target_language: "vi",
            mode: "continue",
            rerun: true,
            phase: "analyze",
            status: "completed",
            started_at: "2026-12-12T08:00:00.000Z",
            finished_at: "2026-12-12T08:01:30.000Z",
            model: "gpt-4.1",
            reasoning_effort: "medium",
            requests: 4,
            incoming: 1200,
            outgoing: 400,
            total: 1600,
            missing: 1,
            unsent: 1,
            cached_tokens: 300,
            reasoning_tokens: null,
          },
          {
            job_id: "job-beta-002",
            project_id: "proj-1",
            project_title: "Tiên Nghịch",
            run_number: 1,
            volume_id: 3,
            chapter_id: null,
            target_language: "en",
            mode: "single",
            rerun: false,
            phase: "translate",
            status: "error",
            started_at: "2026-12-12T07:30:00.000Z",
            finished_at: "2026-12-12T07:30:45.000Z",
            model: "gpt-4.1-mini",
            reasoning_effort: "low",
            requests: 2,
            incoming: 0,
            outgoing: 0,
            total: 0,
            missing: 2,
            unsent: 0,
            cached_tokens: null,
            reasoning_tokens: 0,
          },
        ];
        // Pad to 30 items on page 1 so Next page is enabled with total=31.
        for (let i = 3; i <= 30; i += 1) {
          page1Runs.push({
            job_id: `job-pad-${i}`,
            project_id: "proj-1",
            project_title: "Tiên Nghịch",
            run_number: 1,
            volume_id: null,
            chapter_id: null,
            target_language: "vi",
            mode: "continue",
            rerun: false,
            phase: "analyze",
            status: "completed",
            started_at: "2026-12-12T06:00:00.000Z",
            finished_at: "2026-12-12T06:00:10.000Z",
            model: "gpt-4.1-mini",
            reasoning_effort: null,
            requests: 0,
            incoming: 0,
            outgoing: 0,
            total: 0,
            missing: 0,
            unsent: 0,
            cached_tokens: null,
            reasoning_tokens: null,
          });
        }
        const page2Runs = [
          {
            job_id: "job-probe-031",
            project_id: null,
            project_title: null,
            run_number: null,
            volume_id: null,
            chapter_id: null,
            target_language: null,
            mode: "probe",
            rerun: false,
            phase: "probe",
            status: "completed",
            started_at: "2026-12-12T05:00:00.000Z",
            finished_at: "2026-12-12T05:00:01.000Z",
            model: "gpt-4.1-mini",
            reasoning_effort: null,
            requests: 1,
            incoming: 10,
            outgoing: 5,
            total: 15,
            missing: 0,
            unsent: 0,
            cached_tokens: null,
            reasoning_tokens: null,
          },
        ];

        const detailsByJob = {
          "job-alpha-001": {
            run: page1Runs[0],
            phases: [
              {
                phase: "analyze",
                status: "completed",
                started_at: "2026-12-12T08:00:00.000Z",
                finished_at: "2026-12-12T08:00:25.000Z",
                requests: 2,
                incoming: 500,
                outgoing: 150,
                total: 650,
                missing: 0,
                unsent: 0,
                cached_tokens: 100,
                reasoning_tokens: null,
              },
              {
                phase: "translate",
                status: "completed",
                started_at: "2026-12-12T08:00:26.000Z",
                finished_at: "2026-12-12T08:01:10.000Z",
                requests: 2,
                incoming: 700,
                outgoing: 250,
                total: 950,
                missing: 1,
                unsent: 1,
                cached_tokens: 200,
                reasoning_tokens: null,
              },
              {
                phase: "synthesize_audio",
                status: "completed",
                started_at: "2026-12-12T08:01:11.000Z",
                finished_at: "2026-12-12T08:01:30.000Z",
                requests: 0,
                incoming: 0,
                outgoing: 0,
                total: 0,
                missing: 0,
                unsent: 0,
                cached_tokens: null,
                reasoning_tokens: null,
              },
            ],
            attempts: [
              {
                phase: "analyze",
                kind: "analysis",
                operation: "pass_1",
                chapter: 12,
                chapter_title: "Khởi đầu",
                volume_id: 3,
                unit: 1,
                batch_index: 1,
                batch_count: 1,
                model: "gpt-4.1",
                status: "ok",
                recorded_at: "2026-12-12T08:00:10.000Z",
                sent: true,
                incoming: 500,
                outgoing: 150,
                total: 650,
                reasoning_tokens: null,
                cached_tokens: 100,
                duration_ms: 1450,
                payload_chars: 4200,
                instruction_chars: 800,
                schema_chars: 320,
                request_id: "req-a1",
              },
              {
                phase: "translate",
                kind: "translation",
                operation: "batch",
                chapter: 12,
                chapter_title: "Khởi đầu",
                volume_id: 3,
                unit: 10,
                batch_index: 1,
                batch_count: 2,
                model: "gpt-4.1",
                status: "ok",
                recorded_at: "2026-12-12T08:00:40.000Z",
                sent: true,
                incoming: 700,
                outgoing: null,
                total: null,
                reasoning_tokens: null,
                cached_tokens: 200,
                duration_ms: 2100,
                payload_chars: 12500,
                instruction_chars: 950,
                schema_chars: 280,
                request_id: "req-a2",
              },
              {
                phase: "translate",
                kind: "translation",
                operation: "batch",
                chapter: 12,
                chapter_title: "Khởi đầu",
                volume_id: 3,
                unit: 20,
                batch_index: 2,
                batch_count: 2,
                model: "gpt-4.1",
                status: "cancelled",
                recorded_at: "2026-12-12T08:00:50.000Z",
                sent: false,
                incoming: null,
                outgoing: null,
                total: null,
                reasoning_tokens: null,
                cached_tokens: null,
                duration_ms: 15,
                payload_chars: 3100,
                instruction_chars: 950,
                schema_chars: 280,
                request_id: "req-a3",
              },
            ],
          },
          "job-beta-002": {
            run: page1Runs[1],
            phases: [
              {
                phase: "translate",
                status: "error",
                started_at: "2026-12-12T07:30:00.000Z",
                finished_at: "2026-12-12T07:30:45.000Z",
                requests: 2,
                incoming: 0,
                outgoing: 0,
                total: 0,
                missing: 2,
                unsent: 0,
                cached_tokens: null,
                reasoning_tokens: 0,
              },
              {
                phase: "synthesize_audio",
                status: "completed",
                started_at: null,
                finished_at: null,
                requests: 0,
                incoming: 0,
                outgoing: 0,
                total: 0,
                missing: 0,
                unsent: 0,
                cached_tokens: null,
                reasoning_tokens: null,
              },
            ],
            attempts: [
              {
                phase: "translate",
                kind: "translation",
                operation: "batch",
                chapter: 5,
                chapter_title: "Thử thách",
                volume_id: 3,
                unit: 1,
                batch_index: 1,
                batch_count: 1,
                model: "gpt-4.1-mini",
                status: "error",
                recorded_at: "2026-12-12T07:30:20.000Z",
                sent: true,
                incoming: null,
                outgoing: null,
                total: null,
                reasoning_tokens: 0,
                cached_tokens: null,
                duration_ms: 820,
                payload_chars: 6400,
                instruction_chars: 500,
                schema_chars: 200,
                request_id: "req-b1",
              },
            ],
          },
          "job-probe-031": {
            run: page2Runs[0],
            phases: [
              {
                phase: "probe",
                status: "completed",
                started_at: "2026-12-12T05:00:00.000Z",
                finished_at: "2026-12-12T05:00:01.000Z",
                requests: 1,
                incoming: 10,
                outgoing: 5,
                total: 15,
                missing: 0,
                unsent: 0,
                cached_tokens: null,
                reasoning_tokens: null,
              },
            ],
            attempts: [],
          },
        };

        const continuation = {
          ...page1Runs[0], job_id: "job-cont-003", production_id: "production-alpha",
          rerun: false, requests: 1, incoming: 150, outgoing: 50, total: 200,
          missing: 0, unsent: 0, cached_tokens: null,
          started_at: "2026-12-12T08:02:00.000Z", finished_at: "2026-12-12T08:02:01.000Z",
        };
        page1Runs[0].production_id = "production-alpha";
        page1Runs[1].production_id = "production-beta";
        detailsByJob[continuation.job_id] = {
          run: continuation,
          phases: [{ ...detailsByJob["job-alpha-001"].phases[1], requests: 1, incoming: 150, outgoing: 50, total: 200, missing: 0, unsent: 0 }],
          attempts: [{ ...detailsByJob["job-alpha-001"].attempts[1], job_id: continuation.job_id, request_id: "req-cont", chapter_title: "Tiếp tục chương", outgoing: 50, total: 200 }],
        };
        const productions = [
          { ...page1Runs[0], job_id: "production-alpha", production_id: "production-alpha", job_count: 2, requests: 5, incoming: 1350, outgoing: 450, total: 1800 },
          { ...page1Runs[1], job_id: "production-beta", production_id: "production-beta", job_count: 1 },
          { ...page1Runs[0], job_id: "production-rerun", production_id: "production-rerun", job_count: 1, mode: "rerun_all", requests: 1, incoming: 40, outgoing: 10, total: 50, missing: 0, unsent: 0 },
          { ...page1Runs[0], job_id: "production-from", production_id: "production-from", job_count: 1, mode: "from_phase", phase: "translate", requests: 1, incoming: 30, outgoing: 10, total: 40, missing: 0, unsent: 0 },
          { ...page1Runs[0], job_id: "production-single", production_id: "production-single", job_count: 1, mode: "single", phase: "translate", requests: 1, incoming: 20, outgoing: 10, total: 30, missing: 0, unsent: 0 },
          { ...page1Runs[0], job_id: "job-legacy-001", production_id: "job-legacy-001", job_count: 1, rerun: false },
        ];
        const productionDetails = Object.fromEntries(productions.map((run) => [run.job_id, {
          run, phases: [], attempts: [], jobs: [{ ...run, job_count: undefined }],
        }]));
        productionDetails["production-alpha"] = {
          run: productions[0],
          phases: detailsByJob["job-alpha-001"].phases.map((phase) => phase.phase === "translate" ? {
            ...phase, requests: 3, incoming: 850, outgoing: 300, total: 1150,
            duration_ms: 45000, finished_at: "2026-12-12T08:02:01.000Z",
          } : phase),
          attempts: [
            ...detailsByJob["job-alpha-001"].attempts.map((attempt) => ({ ...attempt, job_id: "job-alpha-001" })),
            ...detailsByJob[continuation.job_id].attempts,
          ],
          jobs: [page1Runs[0], continuation],
        };
        productionDetails["production-beta"] = { ...detailsByJob["job-beta-002"], run: productions[1], jobs: [page1Runs[1]] };
        productionDetails["job-legacy-001"].jobs[0].production_id = null;
        let failNextList = false;
        let failNextContributor = true;
        const fakeFetch = async (url) => {
          requestedUrls.push(String(url));
          const parsed = new URL(String(url), "http://127.0.0.1");
          const path = parsed.pathname;
          if (path === "/api/status") {
            return new Response(
              JSON.stringify({
                readiness: { all_configured: true, all_verified: true, components: [] },
                usage: { incoming: 5000, outgoing: 1200, total: 6200, missing: 0, rows: [{ kind: "translation", requests: 10, incoming: 5000, outgoing: 1200, total: 6200 }] },
                max_upload_mb: 100,
              }),
              { status: 200, headers: { "Content-Type": "application/json" } },
            );
          }
          if (path === "/api/projects") {
            return new Response(JSON.stringify({ projects: [] }), {
              status: 200,
              headers: { "Content-Type": "application/json" },
            });
          }
          if (path === "/api/settings") {
            return new Response(
              JSON.stringify({
                global_ai: { base_url: "https://api.example.com/v1", model: "gpt-4.1", mode: "prompt", reasoning_effort: "medium" },
                ai: { base_url: "https://api.example.com/v1", model: "gpt-4.1", mode: "prompt", reasoning_effort: "medium" },
                tts: { engine: "vieneu", profiles: {} },
                readiness: { all_configured: true, all_verified: true, components: [] },
                usage: { incoming: 5000, outgoing: 1200, total: 6200, missing: 0, rows: [{ kind: "translation", requests: 10, incoming: 5000, outgoing: 1200, total: 6200 }] },
                ffmpeg: { state: "verified", state_label: "OK", detail: "" },
              }),
              { status: 200, headers: { "Content-Type": "application/json" } },
            );
          }
          if (path === "/api/usage/productions") {
            return new Response(JSON.stringify({ runs: productions, total: productions.length, unassigned: 4 }), {
              status: 200, headers: { "Content-Type": "application/json" },
            });
          }
          if (path.startsWith("/api/usage/productions/")) {
            const detail = productionDetails[decodeURIComponent(path.slice("/api/usage/productions/".length))];
            return new Response(JSON.stringify(detail), { status: 200, headers: { "Content-Type": "application/json" } });
          }
          if (path === "/api/usage/runs") {
            if (failNextList) {
              failNextList = false;
              return new Response(JSON.stringify({ error: "Lỗi tạm thời máy chủ" }), {
                status: 500,
                headers: { "Content-Type": "application/json" },
              });
            }
            const off = Number(parsed.searchParams.get("offset") || "0");
            const payload =
              off === 30
                ? { runs: page2Runs, total: 31, unassigned: 4 }
                : { runs: page1Runs, total: 31, unassigned: 4 };
            return new Response(JSON.stringify(payload), {
              status: 200,
              headers: { "Content-Type": "application/json" },
            });
          }
          if (path.startsWith("/api/usage/runs/")) {
            const jobId = decodeURIComponent(path.slice("/api/usage/runs/".length));
            const detail = detailsByJob[jobId];
            if (jobId === continuation.job_id && failNextContributor) {
              failNextContributor = false;
              return new Response(JSON.stringify({ error: "Contributor temporarily unavailable" }), { status: 500 });
            }
            if (detail) {
              return new Response(JSON.stringify(detail), {
                status: 200,
                headers: { "Content-Type": "application/json" },
              });
            }
            return new Response(JSON.stringify({ error: "Not found" }), { status: 404 });
          }
          return new Response(JSON.stringify({}), { status: 200, headers: { "Content-Type": "application/json" } });
        };

        const container = byId("studio-app-root");
        const env = mountStudioApp(container, {
          includeShell: true,
          hydrate: false,
          fetch: fakeFetch,
          csrfToken: "test-csrf",
        });
        await env.start();
        await flushPromises();

        // 1. Open Settings -> Overview tab; history must stay collapsed with zero /api/usage/runs requests.
        byId("open-setup-btn").click();
        await flushPromises();
        await new Promise((r) => setTimeout(r, 30));
        byId("settings-tab-overview").click();
        await flushPromises();

        // Existing totals preserved!
        assert.ok(byId("usage-totals").textContent.includes("6.200") || byId("usage-totals").textContent.includes("6,200"));
        assert.equal(byId("usage-rows-tbody").querySelectorAll("tr").length, 1);

        const toggleBtn = byId("usage-history-toggle");
        const bodyEl = byId("usage-history-body");
        assert.equal(toggleBtn.getAttribute("aria-expanded"), "false");
        assert.equal(bodyEl.hidden, true);
        assert.equal(
          requestedUrls.some((u) => u.startsWith("/api/usage/")),
          false,
          "Must not fetch /api/usage/runs before expanding",
        );

        // 2. Default production view aggregates continuations; probes stay in the jobs view.
        toggleBtn.click();
        await flushPromises();
        await new Promise((r) => setTimeout(r, 40));
        assert.ok(requestedUrls.includes("/api/usage/productions?offset=0&limit=30"));
        assert.ok(requestedUrls.includes("/api/usage/productions/production-alpha"));
        assert.equal(requestedUrls.some((url) => url.startsWith("/api/usage/runs")), false);
        assert.equal(byId("usage-history-productions-btn").getAttribute("aria-pressed"), "true");
        assert.ok(bodyEl.textContent.includes("Tổng 6 lần sản xuất"));
        assert.ok(bodyEl.textContent.includes("2 lần thực thi"));
        assert.ok(bodyEl.textContent.includes("Chạy lại toàn bộ"));
        assert.ok(bodyEl.textContent.includes("Chạy lại từ bước đã chọn"));
        assert.ok(bodyEl.textContent.includes("Chạy riêng bước · Chạy lại"));
        assert.equal(bodyEl.textContent.includes("Thử kết nối AI"), false);
        const productionTotals = byId("usage-history-detail-view").querySelector(".usage-history-totals-row").textContent;
        assert.ok(productionTotals.includes("1.800") || productionTotals.includes("1,800"), "Use grouped total, including continuation usage");
        const translationPhase = [...byId("usage-history-detail-view").querySelectorAll(".usage-history-table tbody tr")].find((row) => row.textContent.includes("2. Dịch"));
        assert.ok(translationPhase.textContent.includes("45s"), "Summed duration must exclude idle gaps between jobs");

        const contributorDetails = bodyEl.querySelector(".usage-history-contributing-jobs");
        contributorDetails.querySelector("summary").click();
        const contributorSelect = contributorDetails.querySelector("select");
        assert.deepEqual([...contributorSelect.options].slice(1).map((option) => option.value), ["job-alpha-001", continuation.job_id]);
        contributorSelect.value = continuation.job_id;
        contributorSelect.dispatchEvent(new Event("change", { bubbles: true }));
        await flushPromises();
        await new Promise((r) => setTimeout(r, 30));
        const contributorError = contributorDetails.querySelector('[role="alert"]');
        assert.ok(contributorError.textContent.includes("Contributor temporarily unavailable"));
        contributorError.querySelector("button").click();
        await flushPromises();
        await new Promise((r) => setTimeout(r, 30));
        assert.ok(contributorDetails.textContent.includes("Tiếp tục chương"));
        assert.ok(contributorDetails.querySelector(".usage-history-table"), "Contributing job has its own step breakdown");
        contributorDetails.querySelector(".usage-history-phase-link").click();
        await flushPromises();
        assert.equal(contributorDetails.querySelectorAll(".usage-history-attempts-table").length, 1);

        const productionCompare = byId("usage-history-compare-select");
        productionCompare.value = "production-beta";
        productionCompare.dispatchEvent(new Event("change", { bubbles: true }));
        await flushPromises();
        await new Promise((r) => setTimeout(r, 30));
        assert.ok(requestedUrls.includes("/api/usage/productions/production-beta"));
        const productionComparison = byId("usage-history-compare-view");
        assert.ok(productionComparison.textContent.includes("Đối chiếu hai lần sản xuất"));
        assert.ok(productionComparison.textContent.includes("Thiếu dữ liệu"));
        assert.equal(productionComparison.querySelector("tfoot tr").cells[3].textContent.trim(), "—");
        env.services.i18n.setLocale("en", { persist: false });
        await flushPromises();
        assert.ok(productionComparison.textContent.includes("Production A"));
        assert.ok(productionComparison.textContent.includes("Side-by-side production step comparison"));
        assert.ok(bodyEl.textContent.includes("Individual jobs"));
        assert.ok(bodyEl.textContent.includes("6 productions total"));
        productionComparison.querySelectorAll(".usage-history-inspect-switch button")[1].click();
        await flushPromises();
        assert.ok(productionComparison.querySelector(".usage-history-contributing-jobs").textContent.includes("1 contributing job"));
        env.services.i18n.setLocale("vi", { persist: false });
        await flushPromises();

        // Explicit re-runs are separate comparable productions, with a numeric total delta.
        [...bodyEl.querySelectorAll(".usage-history-run-select")].find((button) => button.textContent.includes("Chạy lại toàn bộ")).click();
        await flushPromises();
        await new Promise((r) => setTimeout(r, 30));
        byId("usage-history-compare-select").value = "production-from";
        byId("usage-history-compare-select").dispatchEvent(new Event("change", { bubbles: true }));
        await flushPromises();
        await new Promise((r) => setTimeout(r, 30));
        const rerunTotal = byId("usage-history-compare-view").querySelector("tfoot tr");
        assert.ok(rerunTotal.cells[1].textContent.includes("50"));
        assert.ok(rerunTotal.cells[2].textContent.includes("40"));
        assert.ok(rerunTotal.cells[3].textContent.includes("-10"));
        assert.ok(rerunTotal.cells[3].textContent.includes("-20%"));
        [...bodyEl.querySelectorAll(".usage-history-run-select")].find((button) => button.textContent.includes("#job-lega")).click();
        await flushPromises();
        await new Promise((r) => setTimeout(r, 30));
        byId("usage-history-clear-compare-btn").click();
        await flushPromises();
        assert.ok(byId("usage-history-detail-view").textContent.includes("Lịch sử chưa phân nhóm"), "An old ungrouped job stays its own historical production");

        // Independent jobs preserve existing detail, comparison, errors and pagination.
        byId("usage-history-jobs-btn").click();
        await flushPromises();
        await new Promise((r) => setTimeout(r, 40));
        assert.equal(byId("usage-history-compare-view"), null, "Changing view clears comparison and isolates caches");
        assert.equal(toggleBtn.getAttribute("aria-expanded"), "true");
        assert.equal(bodyEl.hidden, false);
        assert.ok(requestedUrls.includes("/api/usage/runs?offset=0&limit=30"));
        assert.ok(requestedUrls.includes("/api/usage/runs/job-alpha-001"));

        const bodyText = bodyEl.textContent;
        assert.ok(bodyText.includes("Tiên Nghịch"));
        assert.ok(bodyText.includes("Phiên bản sách #2"), "Edition run must be distinct from job ID");
        assert.ok(bodyText.includes("Lần chạy #job-alph"), "Job ID badge must appear");
        assert.ok(bodyText.includes("Tập 3"));
        assert.ok(bodyText.includes("Chương 12"));
        assert.ok(bodyText.includes("Chế độ tiếp tục · Chạy lại"));
        assert.ok(bodyText.includes("4 lượt cũ trước khi theo dõi theo lần chạy"));
        assert.ok(bodyText.includes("0 (cục bộ)"), "Local 0 requests must be distinguished");
        assert.ok(bodyText.includes("Chưa gửi"), "Unsent request must be marked");
        assert.ok(bodyText.includes("Thiếu"), "Missing token metric must be marked");
        assert.ok(bodyText.includes("12,5k ký tự") || bodyText.includes("12.5k ký tự") || bodyText.includes("12.500 ký tự"), "Payload size should display");

        // 2b. Filter attempts by step via phase row link and reset back to All.
        const phaseLink = bodyEl.querySelector(".usage-history-phase-link");
        assert.ok(phaseLink);
        phaseLink.click();
        await flushPromises();
        assert.equal(bodyEl.querySelectorAll(".usage-history-attempts-table").length, 1);
        const allFilterBtn = bodyEl.querySelector(".usage-history-filter-btn");
        assert.ok(allFilterBtn);
        allFilterBtn.click();
        await flushPromises();
        assert.equal(bodyEl.querySelectorAll(".usage-history-attempts-table").length, 2);

        // 3. Select second job to compare side by side by phase incl totals.
        const compareSelect = byId("usage-history-compare-select");
        compareSelect.value = "job-beta-002";
        compareSelect.dispatchEvent(new Event("change", { bubbles: true }));
        await flushPromises();
        await new Promise((r) => setTimeout(r, 40));

        assert.ok(requestedUrls.includes("/api/usage/runs/job-beta-002"));
        const compareView = byId("usage-history-compare-view");
        assert.ok(compareView, "Side-by-side compare view should render");
        assert.ok(compareView.textContent.includes("Thiếu dữ liệu"), "All-missing run B must show Missing data, not 0");
        assert.ok(compareView.textContent.includes("Tổng cộng"), "Totals row must appear in compare table");

        const table = compareView.querySelector(".usage-history-compare-table");
        for (const row of table.rows) {
          assert.equal(row.cells.length, 4, "Keep A, B and delta in their columns even for an absent step");
        }
        assert.equal(table.tFoot.rows[0].cells[3].textContent.trim(), "—", "Missing totals must not imply savings");

        // Switch inspected requests in compare view to Run B ("Thử thách").
        const inspectButtons = compareView.querySelectorAll(".usage-history-inspect-switch .usage-history-filter-btn");
        assert.equal(inspectButtons.length, 2);
        inspectButtons[1].click();
        await flushPromises();
        assert.ok(compareView.textContent.includes("Thử thách"));

        // 4. Switch UI locale to EN and verify live translation without losing comparison.
        env.services.i18n.setLocale("en", { persist: false });
        await flushPromises();
        assert.ok(toggleBtn.textContent.includes("Per-run usage history"));
        assert.ok(compareView.textContent.includes("Side-by-side step comparison"));
        assert.ok(compareView.textContent.includes("Missing data"));
        assert.ok(compareView.textContent.includes("0 local"));

        // 5. Clear comparison and test Refresh (including error + retry) + Pagination to page 2.
        byId("usage-history-clear-compare-btn").click();
        await flushPromises();
        assert.equal(byId("usage-history-compare-view"), null);

        failNextList = true;
        byId("usage-history-refresh-btn").click();
        await flushPromises();
        await new Promise((r) => setTimeout(r, 30));
        const alertEl = bodyEl.querySelector('[role="alert"]');
        assert.ok(alertEl && alertEl.textContent.includes("Lỗi tạm thời máy chủ"));
        alertEl.querySelector("button").click();
        await flushPromises();
        await new Promise((r) => setTimeout(r, 30));
        assert.equal(bodyEl.querySelector('[role="alert"]'), null);

        byId("usage-history-next-btn").click();
        await flushPromises();
        await new Promise((r) => setTimeout(r, 30));
        assert.ok(requestedUrls.includes("/api/usage/runs?offset=30&limit=30"));
        assert.ok(bodyEl.textContent.includes("AI connection test"));

        env.dispose();
        """
    )

    run_studio_browser_unit(
        session_label="usage_history_frontend",
        viewport=viewport,
        cases=[
            {
                "name": "usage_history_expand_detail_compare_paginate_i18n",
                "bodyMode": "custom",
                "bodyHtml": '<div id="studio-app-root" data-studio-app="studio"></div>',
                "script": browser_script,
            }
        ],
    )
