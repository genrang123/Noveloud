"""Focused Chromium & ESM tests for Studio rerun controls and pending_rerun resume."""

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


def test_studio_rerun_i18n_catalog_coverage_and_syntax() -> None:
    studio_dir = FRONTEND_SRC_DIR / "features" / "studio"
    check_frontend_files_syntax(
        [
            studio_dir / "constants.js",
            studio_dir / "state.js",
            studio_dir / "elements.js",
            studio_dir / "phases.js",
            studio_dir / "output.js",
            studio_dir / "runs.js",
            studio_dir / "network.js",
            studio_dir / "localeRefresh.js",
            studio_dir / "presentation" / "store.js",
            studio_dir / "presentation" / "viewModels.js",
            studio_dir / "events" / "shared.js",
            studio_dir / "events" / "workspaceAndOutput.js",
            studio_dir / "components" / "WorkspacePhase.jsx",
            studio_dir / "components" / "OutputPane.jsx",
            studio_dir / "components" / "WorkflowDialogs.jsx",
            FRONTEND_SRC_DIR / "i18n" / "catalogs" / "workspace.json",
            FRONTEND_SRC_DIR / "i18n" / "catalogs" / "shell.json",
        ]
    )

    script = textwrap.dedent(
        f"""
        import assert from "node:assert/strict";
        import fs from "node:fs";
        import path from "node:path";
        import {{ createI18n }} from "./frontend/src/i18n/index.jsx";

        const studioDir = {json.dumps(str(studio_dir))};
        const filesToCheck = [
          "phases.js",
          "output.js",
          "runs.js",
          "components/WorkspacePhase.jsx",
          "components/OutputPane.jsx",
          "components/WorkflowDialogs.jsx",
        ];

        const i18n = createI18n({{
          window: null,
          document: null,
          storage: null,
          prepaint: false,
          exposeGlobal: false,
        }});
        assert.deepEqual(i18n.getConflicts(), [], "Catalogs must have zero conflicts");

        const callRe = /\\bt\\(\\s*(?:"((?:\\\\.|[^"\\\\])*)"|'((?:\\\\.|[^'\\\\])*)')/g;
        const missing = [];
        const untranslated = [];
        i18n.setLocale("en", {{ persist: false }});
        for (const rel of filesToCheck) {{
          const src = fs.readFileSync(path.join(studioDir, rel), "utf8");
          let m;
          while ((m = callRe.exec(src)) !== null) {{
            const key = (m[1] !== undefined ? m[1] : m[2]).replace(/\\\\"/g, '"').replace(/\\\\'/g, "'");
            if (!i18n.has(key, "en")) {{
              missing.push(`${{rel}}: ${{key}}`);
            }} else if (i18n.t(key) === key && /[a-zA-ZÀ-ỹ]/.test(key.replace(/\\{{[^}}]+\\}}/g, ""))) {{
              untranslated.push(`${{rel}}: ${{key}}`);
            }}
          }}
        }}
        assert.deepEqual(missing, [], "Missing EN translations for rerun control strings");
        assert.deepEqual(untranslated, [], "EN translation identical to VI source");
        i18n.dispose();
        console.log("RERUN_I18N_COVERAGE_OK");
        """
    )
    proc = run_frontend_esm(script, loader="js")
    assert "RERUN_I18N_COVERAGE_OK" in proc.stdout


def _shared_rerun_setup_js() -> str:
    return r"""
const { byId } = window.__studioTest;

window.__rc = {
  posts: [],
  pendingSwitch: null,
  nextRunBehavior: null,
  nextConsentError: null,
  currentDetail: null,
  makeDetail(phases, opts = {}) {
    const editionMode = opts.editionMode || "translate";
    const language = opts.language || (editionMode === "original" ? "en" : "vi");
    return {
      id: opts.id || "proj-1",
      title: opts.title || "Kiếm Khách Hành",
      active_run_number: opts.runNumber !== undefined ? opts.runNumber : 2,
      supports_pipeline: opts.supportsPipeline !== undefined ? opts.supportsPipeline : true,
      read_only: Boolean(opts.readOnly),
      selected_volume_id: opts.volumeId !== undefined ? opts.volumeId : 1,
      volumes: opts.volumes || [
        { id: 1, title: "Quyển Nhất", chapters_count: 1 },
        { id: 2, title: "Quyển Nhì", chapters_count: 1 },
      ],
      edition: {
        language,
        language_label: language === "en" ? "Tiếng Anh" : "Tiếng Việt",
        mode: editionMode,
        source_language: "zh",
        source_confirmed: opts.sourceConfirmed !== undefined ? opts.sourceConfirmed : true,
        source_confirmation_required: Boolean(opts.sourceConfirmationRequired),
        available_languages: [language],
      },
      phases,
      next_phase: opts.nextPhase !== undefined ? opts.nextPhase : null,
      pending_rerun: opts.pendingRerun !== undefined ? opts.pendingRerun : null,
      scope_revision: opts.scopeRev || "rev-2026",
      dialogue_narrator_issues: [],
      consent: {
        required: opts.consentRequired !== undefined ? opts.consentRequired : false,
        granted: opts.consentGranted !== undefined ? opts.consentGranted : true,
        endpoint: opts.endpoint !== undefined ? opts.endpoint : "http://127.0.0.1:18080/v1",
        model: opts.model !== undefined ? opts.model : "gpt-test",
        data_notice: opts.dataNotice || "",
        cost_notice: opts.costNotice || "",
      },
      readiness: { all_configured: true, all_verified: true, summary: "OK", setup_note: "", components: [] },
      chapters: [
        {
          id: 1,
          index: 1,
          volume_id: 1,
          title: "Chương 1",
          included: true,
          analyzed: true,
          translated: true,
          audio_ready: true,
        },
      ],
      merged_audio: { available: false },
      job: {
        status: opts.jobStatus || (opts.jobActive ? "running" : "idle"),
        active: Boolean(opts.jobActive),
        phase: opts.jobPhase || null,
        error: opts.jobError || null,
        recent_logs: [],
      },
      stats: {
        total_chapters: 1,
        included_chapters: opts.includedChapters !== undefined ? opts.includedChapters : 1,
        omitted_chapters: 0,
        analyzed_chapters: 1,
        translated_chapters: 1,
        current_audio_chapters: 1,
        chapter_audio_chapters: 1,
        merged_only_chapters: 0,
      },
    };
  },
  donePhases(original = false) {
    if (original) {
      return [
        { id: "analyze", index: 1, label: "1. Phân tích", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
        { id: "translate", index: 2, label: "2. Dịch", state: "done", skipped: true, done_units: 1, total_units: 1, can_run: false, blockers: [] },
        { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "done", done_units: 2, total_units: 2, can_run: false, blockers: [] },
        { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
        { id: "merge_export", index: 5, label: "5. Ghép audio", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
      ];
    }
    return [
      { id: "analyze", index: 1, label: "1. Phân tích", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
      { id: "translate", index: 2, label: "2. Dịch", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
      { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "done", done_units: 2, total_units: 2, can_run: false, blockers: [] },
      { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
      { id: "merge_export", index: 5, label: "5. Ghép audio", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
    ];
  },
};

window.__rc.currentDetail = window.__rc.makeDetail(window.__rc.donePhases(false));

window.setTimeout = () => 1;
window.clearTimeout = () => {};

window.fetch = async (url, init = {}) => {
  const st = window.__rc;
  const method = (init.method || "GET").toUpperCase();
  const body = init.body ? JSON.parse(init.body) : null;
  if (method === "POST") {
    st.posts.push({ url, body });
    if (url.endsWith("/consent")) {
      if (st.nextConsentError) {
        const err = st.nextConsentError;
        st.nextConsentError = null;
        return { ok: false, status: err.status || 409, async json() { return err.payload; } };
      }
      const next = Object.assign({}, st.currentDetail, {
        consent: Object.assign({}, st.currentDetail.consent, { granted: true }),
      });
      st.currentDetail = next;
      return { ok: true, status: 200, async json() { return next; } };
    }
    if (url.endsWith("/run") && st.nextRunBehavior) {
      const behavior = typeof st.nextRunBehavior === "function"
        ? st.nextRunBehavior(body)
        : st.nextRunBehavior;
      if (behavior && behavior.once !== false) {
        st.nextRunBehavior = null;
      }
      if (behavior) {
        return {
          ok: behavior.status >= 200 && behavior.status < 300,
          status: behavior.status,
          async json() { return behavior.payload; },
        };
      }
    }
    return {
      ok: true,
      status: 202,
      async json() {
        return Object.assign({}, st.currentDetail, { status: "started", job_id: "job-101" });
      },
    };
  }
  if (url === "/api/status") {
    return {
      ok: true,
      status: 200,
      async json() {
        return { readiness: { all_configured: true, all_verified: true, components: [] }, usage: { total: 0, rows: [] } };
      },
    };
  }
  if (url === "/api/projects") {
    return {
      ok: true,
      status: 200,
      async json() {
        return {
          projects: [
            { id: "proj-1", title: "Kiếm Khách Hành", volumes_count: 2, included_chapters: 1, current_audio_chapters: 1, job_active: false },
            { id: "proj-2", title: "Truyện Khác", volumes_count: 1, included_chapters: 1, current_audio_chapters: 1, job_active: false },
          ],
        };
      },
    };
  }
  if (url.startsWith("/api/projects/proj-1") || url.startsWith("/api/projects/proj-2")) {
    if (url.includes("/voices")) {
      return { ok: true, status: 200, async json() { return { engine: "vieneu", roles: [], voices: [] }; } };
    }
    if (url.includes("/runs")) {
      return { ok: true, status: 200, async json() { return { active_run_number: 2, runs: [{ number: 2, main: true, active: true }] }; } };
    }
    if (st.pendingSwitch) return await st.pendingSwitch;
    return { ok: true, status: 200, async json() { return st.currentDetail; } };
  }
  return { ok: true, status: 200, async json() { return {}; } };
};
"""


def test_studio_rerun_modes_confirm_and_dialogs(tmp_path: Path) -> None:
    test_js = r"""
const { assert, flush, byId, dispatch } = window.__studioTest;
const st = window.__rc;

await window.__studioFixture.mountStudioFixture({
  registerControls: false,
  exposeGlobals: false,
  features: ["i18n", "feedback", "reader", "player"],
});
await flush();

const strip = byId("phase-strip");
const selectTab = async (idx, pid) => {
  strip.selected = idx;
  strip.value = pid;
  dispatch(strip, "change", { detail: { index: idx, value: pid } });
  await flush();
};
const reloadProject = async () => {
  byId("project-list").children[0].children[0].click();
  await flush();
};

// 1) Step 1 (analyze): ONLY single-phase icon titled 'Chỉ chạy lại bước này', NO 'from_phase'
await selectTab(0, "analyze");
let panel = byId("phase-panel-analyze");
let singleBtn = panel.querySelector('[data-action-kind="rerun"]');
let fromBtn = panel.querySelector('[data-action-kind="rerun-from-phase"]');
assert.ok(singleBtn && !singleBtn.disabled, "Step 1 single rerun icon must exist and be enabled");
assert.strictEqual(singleBtn.getAttribute("aria-label"), "Chỉ chạy lại bước này (1. Phân tích)");
assert.strictEqual(singleBtn.textContent.trim(), "Chỉ chạy lại bước này");
assert.strictEqual(singleBtn.title, "Chỉ chạy lại bước này");
assert.strictEqual(fromBtn, null, "Step 1 must NOT show 'Chạy lại từ bước này'");

// Direct click on phase-only icon dispatches mode=single, phase=analyze, rerun=true
st.posts.length = 0;
singleBtn.click();
await flush();
assert.strictEqual(st.posts.length, 1);
assert.strictEqual(st.posts[0].body.mode, "single");
assert.strictEqual(st.posts[0].body.phase, "analyze");
assert.strictEqual(st.posts[0].body.rerun, true);
assert.strictEqual(st.posts[0].body.volume_id, 1);
assert.strictEqual(st.posts[0].body.expected_run_number, 2);
assert.strictEqual(st.posts[0].body.scope_revision, "rev-2026");
assert.strictEqual(st.posts[0].body.language, "vi");

// 2) Step 2 (translate): single icon + 'Chạy lại từ bước này' with clear confirmation modal
await selectTab(1, "translate");
panel = byId("phase-panel-translate");
singleBtn = panel.querySelector('[data-action-kind="rerun"]');
fromBtn = panel.querySelector('[data-action-kind="rerun-from-phase"]');
assert.ok(singleBtn && fromBtn, "Step 2 must show both single icon and 'Chạy lại từ bước này'");
assert.strictEqual(singleBtn.title, "Chỉ chạy lại bước này");
assert.strictEqual(fromBtn.textContent.trim(), "Chạy lại từ bước này");
assert.strictEqual(fromBtn.disabled, false);

// Clicking 'Chạy lại từ bước này' opens confirmation dialog (0 POSTs before confirm)
st.posts.length = 0;
fromBtn.focus();
fromBtn.click();
await flush();
assert.strictEqual(st.posts.length, 0, "Must require confirmation before dispatching from_phase");
const confirmDlg = byId("rerun-confirm-dialog");
assert.ok(confirmDlg && confirmDlg.open, "Rerun confirmation dialog must open");
assert.ok(byId("rerun-confirm-title").textContent.includes("bước 2. Dịch"));
assert.strictEqual(byId("rerun-confirm-scope").textContent, "Tập 1: Quyển Nhất");
assert.ok(byId("rerun-confirm-edition").textContent.includes("Tiếng Việt"));
assert.strictEqual(byId("rerun-confirm-steps").textContent, "2. Dịch → 3. Gán giọng → 4. Tạo audio → 5. Ghép");
assert.ok(byId("rerun-confirm-effect").textContent.includes("Dịch lại"));
assert.ok(byId("rerun-confirm-cost").textContent.includes("127.0.0.1:18080/v1"));

// Cancel closes dialog, emits 0 POSTs, restores focus
byId("rerun-confirm-cancel-btn").click();
await flush();
assert.strictEqual(confirmDlg.open, false);
assert.strictEqual(st.posts.length, 0);
assert.strictEqual(document.activeElement, fromBtn);

// Re-open and confirm -> dispatches mode='from_phase', phase='translate', rerun=true + pins
fromBtn.click();
await flush();
byId("rerun-confirm-btn").click();
await flush();
assert.strictEqual(confirmDlg.open, false);
assert.strictEqual(st.posts.length, 1);
assert.strictEqual(st.posts[0].body.mode, "from_phase");
assert.strictEqual(st.posts[0].body.phase, "translate");
assert.strictEqual(st.posts[0].body.rerun, true);
assert.strictEqual(st.posts[0].body.volume_id, 1);
assert.strictEqual(st.posts[0].body.expected_run_number, 2);
assert.strictEqual(st.posts[0].body.scope_revision, "rev-2026");
assert.strictEqual(st.posts[0].body.expected_endpoint, "http://127.0.0.1:18080/v1");
assert.strictEqual(st.posts[0].body.expected_model, "gpt-test");
assert.strictEqual(st.posts[0].body.language, "vi");
assert.strictEqual(st.posts[0].body.expected_language, "vi");

// 3) Step 3 (assign_voices) & Step 4 (synthesize_audio): both show 'Chạy lại từ bước này'
await selectTab(2, "assign_voices");
panel = byId("phase-panel-assign_voices");
singleBtn = panel.querySelector('[data-action-kind="rerun"]');
fromBtn = panel.querySelector('[data-action-kind="rerun-from-phase"]');
assert.ok(singleBtn.title.includes("Chỉ chạy lại bước này") && singleBtn.title.includes("giữ nguyên giọng đã gán"));
assert.ok(fromBtn && !fromBtn.disabled);

await selectTab(3, "synthesize_audio");
panel = byId("phase-panel-synthesize_audio");
fromBtn = panel.querySelector('[data-action-kind="rerun-from-phase"]');
assert.ok(fromBtn && !fromBtn.disabled);
fromBtn.click();
await flush();
assert.strictEqual(byId("rerun-confirm-steps").textContent, "4. Tạo audio → 5. Ghép");
assert.ok(byId("rerun-confirm-cost").textContent.includes("0 phí API AI"));
byId("rerun-confirm-cancel-btn").click();
await flush();

// 4) Step 5 (merge_export): NO 'Chạy lại từ bước này'
await selectTab(4, "merge_export");
panel = byId("phase-panel-merge_export");
assert.ok(panel.querySelector('[data-action-kind="rerun"]'));
assert.strictEqual(panel.querySelector('[data-action-kind="rerun-from-phase"]'), null, "Step 5 must NOT show 'Chạy lại từ bước này'");

// 5) Separate accessible 'Chạy lại toàn bộ' in OutputPane -> confirms scope/effects/costs & dispatches mode='rerun_all', rerun=true, NO phase
const rerunAllBtn = byId("rerun-all-btn");
assert.ok(rerunAllBtn && !rerunAllBtn.disabled, "OutputPane must expose enabled 'Chạy lại toàn bộ' button");
assert.strictEqual(rerunAllBtn.textContent.trim(), "Chạy lại toàn bộ");
assert.ok(rerunAllBtn.getAttribute("aria-label").includes("Tiếng Việt") && rerunAllBtn.getAttribute("aria-label").includes("Quyển Nhất"));
st.posts.length = 0;
rerunAllBtn.click();
await flush();
assert.strictEqual(st.posts.length, 0, "rerun_all must require confirmation before dispatch");
assert.strictEqual(confirmDlg.open, true);
assert.strictEqual(byId("rerun-confirm-title").textContent, "Xác nhận chạy lại toàn bộ");
assert.strictEqual(byId("rerun-confirm-steps").textContent, "1. Phân tích → 2. Dịch → 3. Gán giọng → 4. Tạo audio → 5. Ghép");
byId("rerun-confirm-btn").click();
await flush();
assert.strictEqual(st.posts.length, 1);
assert.strictEqual(st.posts[0].body.mode, "rerun_all");
assert.strictEqual(st.posts[0].body.rerun, true);
assert.strictEqual("phase" in st.posts[0].body, false, "rerun_all MUST NOT send phase");
assert.strictEqual(st.posts[0].body.volume_id, 1);
assert.strictEqual(st.posts[0].body.expected_run_number, 2);

// 6) ConsentDialog & UncertainRetryDialog preserve from_phase & rerun_all modes + pins
st.currentDetail = st.makeDetail(st.donePhases(false), {
  consentRequired: true,
  consentGranted: false,
  volumeId: null,
  scopeRev: "rev-consent",
});
await reloadProject();
await selectTab(1, "translate");
st.posts.length = 0;
byId("phase-panel-translate").querySelector('[data-action-kind="rerun-from-phase"]').click();
await flush();
assert.strictEqual(byId("rerun-confirm-scope").textContent, "Tất cả (2 tập)");
byId("rerun-confirm-btn").click();
await flush();
assert.strictEqual(st.posts.length, 0, "Pre-consent must pause before POST /run");
assert.strictEqual(byId("consent-dialog").open, true);
assert.ok(byId("consent-phase").textContent.includes("Dịch → ghép audio"));
byId("consent-confirm-btn").click();
await flush();
assert.strictEqual(st.posts.length, 2, "Consent confirm must POST /consent then POST /run");
assert.strictEqual(st.posts[1].body.mode, "from_phase");
assert.strictEqual(st.posts[1].body.phase, "translate");
assert.strictEqual(st.posts[1].body.rerun, true);
assert.strictEqual(st.posts[1].body.volume_id, null);

// Uncertain retry dialog preserves rerun_all (no phase) + pins + retry_token
st.posts.length = 0;
st.nextRunBehavior = {
  status: 409,
  payload: {
    code: "uncertain_confirmation_required",
    error: { message: "Uncertain analysis request" },
    details: {
      retry_token: "tok-rerun-all-1",
      phase: "analyze",
      active_run_number: 2,
      scope_revision: "rev-consent",
      endpoint: "http://127.0.0.1:18080/v1",
      model: "gpt-test",
      language: "vi",
      items: [{ phase: "analyze", kind: "script", chapter_id: 1 }],
    },
  },
};
byId("rerun-all-btn").click();
await flush();
byId("rerun-confirm-btn").click();
await flush();
assert.strictEqual(st.posts.length, 1);
assert.strictEqual(byId("uncertain-dialog").open, true);
byId("uncertain-confirm-btn").click();
await flush();
assert.strictEqual(st.posts.length, 2);
assert.strictEqual(st.posts[1].body.mode, "rerun_all");
assert.strictEqual(st.posts[1].body.rerun, true);
assert.strictEqual(st.posts[1].body.retry_token, "tok-rerun-all-1");
assert.strictEqual("phase" in st.posts[1].body, false, "Uncertain confirm for rerun_all must omit phase");
"""
    run_studio_browser_unit(
        session_label="studio-rerun-modes",
        tmp_path=tmp_path,
        cases=[
            {
                "name": "rerun-modes-and-confirm-dialogs",
                "bodyMode": "index",
                "postReactSetupJs": _shared_rerun_setup_js(),
                "testJs": test_js,
            }
        ],
    )


def test_studio_pending_rerun_resume_and_non_rerun_preserved(tmp_path: Path) -> None:
    test_js = r"""
const { assert, flush, byId, dispatch } = window.__studioTest;
const st = window.__rc;

await window.__studioFixture.mountStudioFixture({
  registerControls: false,
  exposeGlobals: false,
  features: ["i18n", "feedback", "reader", "player"],
});
await flush();

const reloadProject = async () => {
  byId("project-list").children[0].children[0].click();
  await flush();
};

const primaryBtn = byId("primary-action-btn");
const autoToggle = byId("phase-auto-toggle");

// 1) Usual non-rerun behavior when all phases are done & pending_rerun is null -> completed & disabled
assert.strictEqual(primaryBtn.disabled, true);
assert.strictEqual(byId("primary-action-label").textContent, "Đã hoàn tất");

// 2) pending_rerun exists even when all old phases are 'done' AND Auto is OFF -> Continue enabled & submits mode:'continue', resume_production_id WITHOUT rerun or phase
autoToggle.checked = false;
dispatch(autoToggle, "change");
await flush();

st.currentDetail = st.makeDetail(st.donePhases(false), {
  pendingRerun: {
    mode: "from_phase",
    phase: "translate",
    production_id: "0123456789abcdef",
  },
  scopeRev: "rev-resume-1",
});
await reloadProject();
assert.strictEqual(primaryBtn.disabled, false, "Primary Continue must be available when pending_rerun exists even if old output is complete");
assert.strictEqual(byId("primary-action-label").textContent, "Tiếp tục");
assert.ok(primaryBtn.title.includes("bước 2. Dịch"), `Expected interrupted step hint in title, got: ${primaryBtn.title}`);

st.posts.length = 0;
primaryBtn.click();
await flush();
assert.strictEqual(st.posts.length, 1);
assert.strictEqual(st.posts[0].body.mode, "continue");
assert.strictEqual(st.posts[0].body.resume_production_id, "0123456789abcdef");
assert.strictEqual("rerun" in st.posts[0].body, false, "Resume submit MUST NOT include rerun flag");
assert.strictEqual("phase" in st.posts[0].body, false, "Resume submit MUST NOT include phase");
assert.strictEqual(st.posts[0].body.scope_revision, "rev-resume-1");

// 3) pending_rerun single rerun (paused/failed) through Consent + Uncertain -> still submits mode:'continue', resume_production_id without rerun or phase
st.currentDetail = st.makeDetail(st.donePhases(false), {
  pendingRerun: {
    mode: "single",
    phase: "synthesize_audio",
    production_id: "fedcba9876543210",
  },
  consentRequired: true,
  consentGranted: false,
  jobStatus: "uncertain",
  scopeRev: "rev-resume-2",
});
await reloadProject();
assert.strictEqual(primaryBtn.disabled, false);

// First POST hits 409 uncertain_confirmation_required -> confirm Uncertain -> hits 409 consent_required -> confirm Consent -> 202!
let step = 0;
st.nextRunBehavior = () => {
  step += 1;
  if (step === 1) {
    return {
      once: false,
      status: 409,
      payload: {
        code: "uncertain_confirmation_required",
        error: { message: "Interrupted AI call" },
        details: {
          retry_token: "tok-resume-1",
          phase: "analyze",
          active_run_number: 2,
          scope_revision: "rev-resume-2",
          endpoint: "http://127.0.0.1:18080/v1",
          model: "gpt-test",
          language: "vi",
          items: [{ phase: "analyze", kind: "script", chapter_id: 1 }],
        },
      },
    };
  }
  if (step === 2) {
    return {
      once: false,
      status: 409,
      payload: {
        code: "consent_required",
        error: { message: "Consent needed" },
        details: {
          phase: "analyze",
          active_run_number: 2,
          scope_revision: "rev-resume-2",
          endpoint: "http://127.0.0.1:18080/v1",
          model: "gpt-test",
          language: "vi",
        },
      },
    };
  }
  return {
    once: false,
    status: 202,
    payload: Object.assign({}, st.currentDetail, { status: "started", job_id: "job-resumed" }),
  };
};

st.posts.length = 0;
primaryBtn.click();
await flush();
assert.strictEqual(byId("uncertain-dialog").open, true);
byId("uncertain-confirm-btn").click();
await flush();
assert.strictEqual(byId("consent-dialog").open, true);
byId("consent-confirm-btn").click();
await flush();

// Posts: [0] initial /run -> 409 uncertain, [1] uncertain /run -> 409 consent, [2] /consent, [3] final /run -> 202
assert.strictEqual(st.posts.length, 4);
for (const idx of [0, 1, 3]) {
  assert.strictEqual(st.posts[idx].body.mode, "continue");
  assert.strictEqual(st.posts[idx].body.resume_production_id, "fedcba9876543210");
  assert.strictEqual("rerun" in st.posts[idx].body, false);
  assert.strictEqual("phase" in st.posts[idx].body, false);
}
assert.strictEqual(st.posts[3].body.retry_token, "tok-resume-1");
st.nextRunBehavior = null;

// 4) Normal non-rerun Auto OFF still sends mode='single', phase='translate', no rerun, no resume_production_id
st.currentDetail = st.makeDetail([
  { id: "analyze", index: 1, label: "1. Phân tích", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "translate", index: 2, label: "2. Dịch", state: "pending", done_units: 0, total_units: 1, can_run: true, blockers: [] },
  { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "blocked", done_units: 0, total_units: 1, can_run: false, blockers: [] },
  { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "blocked", done_units: 0, total_units: 1, can_run: false, blockers: [] },
  { id: "merge_export", index: 5, label: "5. Ghép audio", state: "blocked", done_units: 0, total_units: 1, can_run: false, blockers: [] },
], { nextPhase: "translate", pendingRerun: null, scopeRev: "rev-normal" });
await reloadProject();
const stripEl = byId("phase-strip");
stripEl.selected = 1;
stripEl.value = "translate";
dispatch(stripEl, "change", { detail: { index: 1, value: "translate" } });
await flush();
st.posts.length = 0;
primaryBtn.click();
await flush();
assert.strictEqual(st.posts.length, 1);
assert.strictEqual(st.posts[0].body.mode, "single");
assert.strictEqual(st.posts[0].body.phase, "translate");
assert.strictEqual("rerun" in st.posts[0].body, false);
assert.strictEqual("resume_production_id" in st.posts[0].body, false);
"""
    run_studio_browser_unit(
        session_label="studio-pending-rerun-resume",
        tmp_path=tmp_path,
        cases=[
            {
                "name": "pending-rerun-resume-and-normal-flow",
                "bodyMode": "index",
                "postReactSetupJs": _shared_rerun_setup_js(),
                "testJs": test_js,
            }
        ],
    )


def test_studio_rerun_guards_original_i18n_and_mobile(tmp_path: Path) -> None:
    test_js = r"""
const { assert, flush, byId, dispatch } = window.__studioTest;
const st = window.__rc;

const mounted = await window.__studioFixture.mountStudioFixture({
  registerControls: false,
  exposeGlobals: false,
  features: ["i18n", "feedback", "reader", "player"],
});
await flush();

const selectTab = async (idx, pid) => {
  const stripEl = byId("phase-strip");
  stripEl.selected = idx;
  stripEl.value = pid;
  dispatch(stripEl, "change", { detail: { index: idx, value: pid } });
  await flush();
};
const reloadProject = async () => {
  byId("project-list").children[0].children[0].click();
  await flush();
};

// 1) Original-language edition: 4 tabs (no translate), from_phase only on assign_voices & synthesize_audio
st.currentDetail = st.makeDetail(st.donePhases(true), {
  editionMode: "original",
  language: "en",
  scopeRev: "rev-orig",
});
await reloadProject();
assert.strictEqual(byId("phase-strip").querySelectorAll("option").length, 4, "Original edition must expose 4 phase tabs");
await selectTab(0, "analyze");
assert.strictEqual(byId("phase-panel-analyze").querySelector('[data-action-kind="rerun-from-phase"]'), null);
await selectTab(1, "assign_voices");
const origFromVoices = byId("phase-panel-assign_voices").querySelector('[data-action-kind="rerun-from-phase"]');
assert.ok(origFromVoices && !origFromVoices.disabled);
origFromVoices.click();
await flush();
assert.strictEqual(byId("rerun-confirm-steps").textContent, "2. Gán giọng → 3. Tạo audio → 4. Ghép");
assert.ok(byId("rerun-confirm-edition").textContent.includes("Đọc nguyên tác"));

// 2) Live VI -> EN locale switch updates open RerunConfirmDialog + phase panel + OutputPane
mounted.services.i18n.setLocale("en", { persist: false });
await flush();
assert.strictEqual(byId("rerun-confirm-dialog").open, true);
assert.strictEqual(byId("rerun-confirm-steps").textContent, "2. Assign voices → 3. Audio → 4. Merge");
assert.ok(byId("rerun-confirm-edition").textContent.includes("Read original"));
assert.strictEqual(byId("rerun-all-btn").textContent.trim(), "Re-run all steps");
assert.strictEqual(byId("phase-panel-assign_voices").querySelector('[data-action-kind="rerun"]').title.startsWith("Rerun this step only"), true);
assert.strictEqual(byId("phase-panel-assign_voices").querySelector('[data-action-kind="rerun-from-phase"]').textContent.trim(), "Rerun from this step");
mounted.services.i18n.setLocale("vi", { persist: false });
await flush();
byId("rerun-confirm-cancel-btn").click();
await flush();

// 3) Read-only guard disables single rerun, from_phase, rerun_all, and primary action
st.currentDetail = st.makeDetail(st.donePhases(false), { readOnly: true, scopeRev: "rev-ro" });
await reloadProject();
await selectTab(1, "translate");
assert.strictEqual(byId("phase-panel-translate").querySelector('[data-action-kind="rerun"]').disabled, true);
assert.strictEqual(byId("phase-panel-translate").querySelector('[data-action-kind="rerun-from-phase"]').disabled, true);
assert.strictEqual(byId("rerun-all-btn").disabled, true);
assert.strictEqual(byId("primary-action-btn").disabled, true);

// 4) Busy job guard disables all rerun buttons
st.currentDetail = st.makeDetail(st.donePhases(false), { jobActive: true, jobPhase: "translate", scopeRev: "rev-busy" });
await reloadProject();
await selectTab(1, "translate");
assert.strictEqual(byId("phase-panel-translate").querySelector('[data-action-kind="rerun"]').disabled, true);
assert.strictEqual(byId("phase-panel-translate").querySelector('[data-action-kind="rerun-from-phase"]').disabled, true);
assert.strictEqual(byId("rerun-all-btn").disabled, true);

// 5) Unconfirmed source language guard disables all rerun buttons
st.currentDetail = st.makeDetail(st.donePhases(false), { sourceConfirmed: false, sourceConfirmationRequired: true, scopeRev: "rev-unconf" });
await reloadProject();
await selectTab(1, "translate");
assert.strictEqual(byId("phase-panel-translate").querySelector('[data-action-kind="rerun"]').disabled, true);
assert.strictEqual(byId("phase-panel-translate").querySelector('[data-action-kind="rerun-from-phase"]').disabled, true);
assert.strictEqual(byId("rerun-all-btn").disabled, true);

// 6) In-flight scope switch closes open RerunConfirmDialog and disables buttons
st.currentDetail = st.makeDetail(st.donePhases(false), { scopeRev: "rev-ready" });
await reloadProject();
await selectTab(1, "translate");
byId("rerun-all-btn").click();
await flush();
assert.strictEqual(byId("rerun-confirm-dialog").open, true);
let resolveSwitch;
st.pendingSwitch = new Promise((res) => { resolveSwitch = res; });
byId("project-list").children[1].children[0].click();
await flush();
assert.strictEqual(byId("rerun-confirm-dialog").open, false, "Scope switch must close open rerun confirm dialog");
assert.strictEqual(byId("rerun-all-btn").disabled, true);
resolveSwitch({ ok: true, status: 200, async json() { return st.makeDetail(st.donePhases(false), { id: "proj-2", scopeRev: "rev-p2" }); } });
st.pendingSwitch = null;
await flush();

// 7) Mobile 390px layout check: zero horizontal overflow in phase-status-bar & output-actions
const statusBar = document.querySelector(".phase-status-bar");
const outputActions = document.querySelector(".output-actions");
assert.ok(statusBar.scrollWidth <= statusBar.clientWidth + 1, "Phase status bar must not overflow on mobile");
assert.ok(outputActions.scrollWidth <= outputActions.clientWidth + 1, "Output actions must not overflow on mobile");
"""
    run_studio_browser_unit(
        session_label="studio-rerun-guards-mobile",
        tmp_path=tmp_path,
        viewport={"width": 390, "height": 844, "deviceScaleFactor": 1, "mobile": True},
        cases=[
            {
                "name": "rerun-guards-original-i18n-mobile",
                "bodyMode": "index",
                "postReactSetupJs": _shared_rerun_setup_js(),
                "testJs": test_js,
            }
        ],
    )
