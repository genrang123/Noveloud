"""Focused tests for Studio workspace i18n (frontend/src/features/studio/* + frontend/src/i18n/catalogs/workspace.json)."""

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

_WORKSPACE_STUDIO_MODULES = (
    "core.js",
    "editions.js",
    "network.js",
    "output.js",
    "phases.js",
    "projects.js",
)


def test_workspace_js_syntax_and_catalog_coverage() -> None:
    studio_feature_dir = FRONTEND_SRC_DIR / "features" / "studio"
    check_frontend_files_syntax(
        [
            FRONTEND_SRC_DIR / "i18n" / "index.jsx",
            FRONTEND_SRC_DIR / "i18n" / "catalogs" / "workspace.json",
            studio_feature_dir / "constants.js",
            studio_feature_dir / "createStudioSession.js",
            studio_feature_dir / "StudioEvents.jsx",
            *(studio_feature_dir / name for name in _WORKSPACE_STUDIO_MODULES),
        ]
    )

    script = textwrap.dedent(
        f"""
        import assert from "node:assert/strict";
        import fs from "node:fs";
        import path from "node:path";
        import {{ WORKSPACE_CATALOG, createI18n }} from "./frontend/src/i18n/index.jsx";

        const studioDir = {json.dumps(str(studio_feature_dir))};
        const workspaceModules = {json.dumps(list(_WORKSPACE_STUDIO_MODULES))};

        // 1. Shell + reader + workspace + settings + batch catalogs register cleanly with zero conflicts.
        const combined = createI18n({{
          window: null,
          document: null,
          storage: null,
          prepaint: false,
          exposeGlobal: false,
        }});
        assert.deepEqual(
          combined.getConflicts(),
          [],
          "workspace.json must have zero key conflicts with shell.json, reader.json, settings.json, and batch.json",
        );
        combined.dispose();

        // 2. Standalone createI18n({{ catalogs: ["workspace"] }}) covers every msgid in owned workspace modules.
        const solo = createI18n({{
          window: null,
          document: null,
          storage: null,
          catalogs: ["workspace"],
          prepaint: false,
          exposeGlobal: false,
        }});
        assert.deepEqual(solo.getConflicts(), []);

        const found = new Set();
        const callRe = /\\bt\\(\\s*(?:"((?:\\\\.|[^"\\\\])*)"|'((?:\\\\.|[^'\\\\])*)')/g;
        const keyPropRe = /\\bkey:\\s*"((?:\\\\.|[^"\\\\])*)"/g;
        for (const rel of workspaceModules) {{
          const src = fs.readFileSync(path.join(studioDir, rel), "utf8");
          let m;
          while ((m = callRe.exec(src)) !== null) {{
            found.add((m[1] !== undefined ? m[1] : m[2]).replace(/\\\\"/g, '"').replace(/\\\\'/g, "'"));
          }}
          while ((m = keyPropRe.exec(src)) !== null) {{
            found.add(m[1].replace(/\\\\"/g, '"'));
          }}
        }}
        // Also include phase/label t() keys defined in constants.js (before OMNI_VOICE_EMOTIONS)
        const constantsSrc = fs.readFileSync(path.join(studioDir, "constants.js"), "utf8");
        const omniIdx = constantsSrc.indexOf("OMNI_VOICE_EMOTIONS");
        const wsConstants = omniIdx > 0 ? constantsSrc.slice(0, omniIdx) : constantsSrc;
        let cm;
        while ((cm = callRe.exec(wsConstants)) !== null) {{
          found.add((cm[1] !== undefined ? cm[1] : cm[2]).replace(/\\\\"/g, '"').replace(/\\\\'/g, "'"));
        }}

        assert.ok(found.size >= 80, `Expected comprehensive t() coverage in workspace modules, got ${{found.size}}`);
        const missing = Array.from(found).filter((k) => !solo.has(k, "en"));
        assert.deepEqual(missing, [], "All owned workspace msgids must exist in frontend/src/i18n/catalogs/workspace.json");
        solo.dispose();

        // 3. Verify placeholder parity between every Vietnamese key and English value(s).
        const extractPlaceholders = (str) =>
          Array.from(new Set((String(str).match(/\\{{([a-zA-Z0-9_]+)\\}}/g) || []))).sort();
        assert.ok(Object.keys(WORKSPACE_CATALOG).length >= 80);
        for (const [k, v] of Object.entries(WORKSPACE_CATALOG)) {{
          const expected = extractPlaceholders(k);
          if (typeof v === "string") {{
            assert.deepEqual(extractPlaceholders(v), expected, `Placeholder mismatch for key: ${{k}}`);
          }} else {{
            assert.equal(typeof v.one, "string", `Plural entry missing 'one' for key: ${{k}}`);
            assert.equal(typeof v.other, "string", `Plural entry missing 'other' for key: ${{k}}`);
            assert.deepEqual(extractPlaceholders(v.one), expected, `Placeholder mismatch (one) for key: ${{k}}`);
            assert.deepEqual(extractPlaceholders(v.other), expected, `Placeholder mismatch (other) for key: ${{k}}`);
          }}
        }}
        console.log("CATALOG_AUDIT_OK", found.size);
        """
    )
    proc = run_frontend_esm(script, loader="js")
    assert "CATALOG_AUDIT_OK" in proc.stdout


def test_workspace_standalone_vi_fallback_and_live_locale_switch(tmp_path: Path) -> None:
    shared_setup_template = r"""
const { byId, dispatch } = window.__studioTest;

window.__wsMakeDetail = function makeDetail(
  localeHeader,
  { jobActive = false, jobStatus = "idle", jobMessage = "", dialogueCount = 1, mp3Count = 1 } = {},
) {
  return {
    id: "proj-1",
    title: "Kiếm Khách Hành",
    active_run_number: 2,
    selected_volume_id: 1,
    supports_pipeline: true,
    volumes: [
      { id: 1, title: "Quyển Nhất" },
      { id: 2, title: "Quyển Nhị" },
    ],
    chapters: [
      {
        id: 101,
        index: 1,
        volume_id: 1,
        title: "Chapter 1: Khởi Hành",
        included: true,
        word_count: 1,
        duration_ms: 0,
        audio_ready: true,
        audio_stale: false,
        audio_url: "/audio/101.mp3",
        download_url: "/audio/101.mp3",
        timeline_url: "/timeline/101.json",
        translation_state: "complete",
        blocker: { message: localeHeader === "en" ? "Server blocker" : "Chặn từ máy chủ" },
      },
      {
        id: 102,
        index: 2,
        volume_id: 1,
        title: "Đêm Mưa",
        included: false,
        word_count: 1250,
        duration_ms: 0,
        audio_ready: false,
        audio_merged_only: true,
        translation_state: "complete",
        blocker: null,
      },
    ],
    phases: [
      { id: "analyze", index: 1, label: "1. Phân tích", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
      { id: "translate", index: 2, label: "2. Dịch", state: "partial", done_units: 1, total_units: 2, can_run: true, blockers: [] },
      { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "pending", done_units: 0, total_units: 2, can_run: false, blockers: [{ code: "prerequisite_incomplete" }] },
      { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "pending", done_units: 0, total_units: 2, can_run: false, blockers: [] },
      { id: "merge_export", index: 5, label: "5. Ghép audio", state: "pending", done_units: 0, total_units: 1, can_run: false, blockers: [] },
    ],
    next_phase: "translate",
    stats: {
      included_chapters: 1,
      current_audio_chapters: 1,
      chapter_audio_chapters: 1,
      merged_only_chapters: 1,
    },
    audio_folder: { available: true, mp3_count: mp3Count },
    merged_audio: {
      available: true,
      stream_url: "/merged.mp3",
      download_url: "/merged.mp3",
      timeline_url: "/merged.json",
      scope_label: "Quyển Nhất",
    },
    dialogue_narrator_issues: dialogueCount > 0 ? [{ count: dialogueCount, chapter_id: 101, chapter_title: "Chapter 1: Khởi Hành" }] : [],
    job: {
      active: jobActive,
      status: jobStatus,
      mode: "continue",
      phase: "translate",
      volume_id: 1,
      job_id: "job-1",
      message: jobMessage,
      progress_done: 0,
      progress_total: 2,
      changed_chapter_ids: [],
      updated_at: "2026-12-08T10:00:00Z",
      error: "",
      recovery_hint: "",
      recent_logs: [],
    },
  };
};

// Wire shadowRoot for #phase-strip and instrumentation for #phase-progress (called post-hydration)
function wirePhaseControls() {
  const strip = byId("phase-strip");
  strip.goCalls = [];
  strip.go = (idx, quiet) => { strip.selected = idx; strip.goCalls.push({ idx, quiet }); };
  const phasePairs = [
    ["analyze", "Phân tích"],
    ["translate", "Dịch"],
    ["assign_voices", "Gán giọng"],
    ["synthesize_audio", "Tạo audio"],
    ["merge_export", "Ghép"],
  ];
  const shadowRoot = strip.shadowRoot || strip.attachShadow({ mode: "open" });
  shadowRoot.replaceChildren();
  const tablist = document.createElement("div");
  tablist.setAttribute("role", "tablist");
  shadowRoot.appendChild(tablist);
  for (const [val, lbl] of phasePairs) {
    const tb = document.createElement("button");
    tb.setAttribute("role", "tab");
    tb.dataset.value = val;
    tb.textContent = lbl;
    tablist.appendChild(tb);
  }

  const prog = byId("phase-progress");
  prog.resetCount = 0;
  prog.setCalls = [];
  prog.done = true;
  prog.pct = document.createElement("span");
  prog.setAttribute("done-label", "Hoàn tất ✓");
  prog.reset = () => { prog.resetCount += 1; };
  prog.set = (v, instant) => { prog.setCalls.push({ v, instant }); };
  return { strip, prog };
}

const requests = [];
const timers = [];
const moduleStats = {
  readerLoadCount: 0,
  readerRefreshLocaleCount: 0,
  playerLoadCount: 0,
  playerClearCount: 0,
  playerRefreshLocaleCount: 0,
  translationRefreshLocaleCount: 0,
  voicesRefreshLocaleCount: 0,
  capturedApiRequest: null,
};

window.__ws = {
  requests,
  timers,
  moduleStats,
  strip: null,
  prog: null,
  fetchOverride: null,
  jsonResp: (payload, status = 200) => ({
    ok: status >= 200 && status < 300,
    status,
    json: async () => payload,
  }),
};

window.fetch = async (url, opts = {}) => {
  const method = (opts.method || "GET").toUpperCase();
  const headers = opts.headers || {};
  const localeHeader = headers["X-Studio-Locale"] || headers["x-studio-locale"] || "";
  requests.push({ url, method, localeHeader, body: opts.body });
  if (window.__ws.fetchOverride) {
    const custom = await window.__ws.fetchOverride(url, opts, localeHeader);
    if (custom) return custom;
  }
  const { jsonResp } = window.__ws;
  if (url === "/api/status") {
    return jsonResp({
      max_upload_mb: 120,
      readiness: { all_configured: true, all_verified: true },
    });
  }
  if (url === "/api/projects") {
    return jsonResp({
      projects: [{ id: "proj-1", title: "Kiếm Khách Hành", job_active: false }],
    });
  }
  if (url.startsWith("/api/projects/proj-1/voices")) {
    return jsonResp({
      engine: "vieneu",
      catalog_loaded: true,
      roles: [
        { role: "narrator", label: "Người kể chuyện", gender: "male", assigned: true, voice_label: "Vinh", model_matches: true, valid_in_catalog: true },
        { role: "hero", label: "Lý Bạch", gender: "female", assigned: false, traits: "trầm ấm" },
      ],
    });
  }
  if (url.startsWith("/api/projects/proj-1/runs")) {
    return jsonResp({
      active_run_number: 2,
      runs: [
        { number: 1, main: false, active: false },
        { number: 2, main: true, active: true },
      ],
    });
  }
  if (url.startsWith("/api/projects/proj-1")) {
    return jsonResp(window.__wsMakeDetail(localeHeader));
  }
  return jsonResp({});
};

const readerSpy = {
  init(opts) { moduleStats.capturedApiRequest = opts && opts.apiRequest; },
  async loadChapter() { moduleStats.readerLoadCount += 1; },
  renderEmptyLibrary() {},
  setTimelineMeta() {},
  setActiveCue() {},
  refreshLocale() { moduleStats.readerRefreshLocaleCount += 1; },
  getState() { return { chapterId: 101 }; },
};
const playerSpy = {
  init() {},
  loadTrack() { moduleStats.playerLoadCount += 1; },
  clearTrack() { moduleStats.playerClearCount += 1; },
  releaseForProject() {},
  refreshLocale() { moduleStats.playerRefreshLocaleCount += 1; },
  getState() { return { track: { kind: "chapter", projectId: "proj-1", key: "proj-1:101" } }; },
};
const translationSpy = {
  sync() {},
  refreshLocale() { moduleStats.translationRefreshLocaleCount += 1; },
};
const voicesSpy = {
  sync() {},
  refreshLocale() { moduleStats.voicesRefreshLocaleCount += 1; },
};

window.__wsMount = async function mountWorkspace({ withI18n }) {
  const services = {
    reader: readerSpy,
    player: playerSpy,
    translation: translationSpy,
    voices: voicesSpy,
  };
  if (!withI18n) {
    services.i18n = null;
  }
  await window.__studioFixture.mountStudioFixture({
    services,
    exposeGlobals: true,
    applyI18nDocument: Boolean(withI18n),
    i18nOptions: withI18n ? { catalogs: ["shell", "workspace"], prepaint: false } : undefined,
    beforeStart: () => {
      const wired = wirePhaseControls();
      window.__ws.strip = wired.strip;
      window.__ws.prog = wired.prog;
      window.setTimeout = (fn, ms) => {
        timers.push({ fn, ms });
        return timers.length;
      };
      window.clearTimeout = () => {};
    },
  });
};
"""

    part_a_test_js = r"""
const { assert, flush, byId } = window.__studioTest;
const { requests } = window.__ws;
await flush();

assert.ok(requests.length > 0 && requests.every((r) => r.localeHeader === "vi"), "All standalone requests must send X-Studio-Locale: vi");
assert.strictEqual(byId("project-title").textContent, "Kiếm Khách Hành - Tập 1 Chương 1");
assert.strictEqual(byId("reader-subtitle").textContent, "Chương 1: Chapter 1: Khởi Hành");

const chList = byId("chapter-list");
const ch1Num = chList.children[0].querySelector(".chapter-item-num").textContent;
const ch1Title = chList.children[0].querySelector(".chapter-item-title").textContent;
const ch1Meta = chList.children[0].querySelector(".chapter-item-meta").textContent;
const ch2Badge = chList.children[1].querySelector(".chapter-excluded-badge").textContent;
const ch2Meta = chList.children[1].querySelector(".chapter-item-meta").textContent;
assert.strictEqual(ch1Num, "Chương 1");
assert.strictEqual(ch1Title, "Chapter 1: Khởi Hành", "Book chapter.title must remain verbatim");
assert.strictEqual(ch1Meta, "1 từ · MP3 sẵn sàng");
assert.strictEqual(ch2Badge, "Đã bỏ qua");
assert.ok(ch2Meta.includes("1,3k từ") || ch2Meta.includes("1.3k từ"));
assert.strictEqual(byId("open-audio-folder-btn").getAttribute("aria-label"), "Mở thư mục MP3 cục bộ của dự án hiện tại (1 tệp MP3)");
assert.strictEqual(byId("job-status-text").textContent, "Có 1 đoạn thoại gắn SYS_NARRATOR tại Chapter 1: Khởi Hành.");
"""

    part_b_setup_extra = r"""
window.__wsPartB = {
  activeJob: false,
  jobPollDeferred: null,
  renameDeferred: null,
  currentMp3Count: 1,
  currentDialogueCount: 1,
};
window.__ws.fetchOverride = async (url, opts, localeHeader) => {
  const st = window.__wsPartB;
  const method = (opts.method || "GET").toUpperCase();
  if (url.includes("/job")) {
    return await new Promise((resolve) => {
      st.jobPollDeferred = (payload) => resolve({ ok: true, status: 200, json: async () => payload });
    });
  }
  if (method === "PATCH" && url === "/api/projects/proj-1") {
    return await new Promise((resolve) => {
      st.renameDeferred = (payload) => resolve({ ok: true, status: 200, json: async () => payload });
    });
  }
  if (url.startsWith("/api/projects/proj-1") && !url.includes("/voices") && !url.includes("/runs")) {
    return {
      ok: true,
      status: 200,
      json: async () => window.__wsMakeDetail(localeHeader, {
        jobActive: st.activeJob,
        jobStatus: st.activeJob ? "running" : "idle",
        jobMessage: st.activeJob ? (localeHeader === "en" ? "Translating..." : "Đang dịch...") : "",
        dialogueCount: st.currentDialogueCount,
        mp3Count: st.currentMp3Count,
      }),
    };
  }
  return null;
};
"""

    part_b_test_js = r"""
const { assert, flush, byId, dispatch } = window.__studioTest;
const { requests, timers, moduleStats, strip, prog } = window.__ws;
const st = window.__wsPartB;
await flush();

const tileBtnBefore = byId("project-list").children[0].children[0];
const ch1WrapBefore = byId("chapter-list").children[0];
assert.strictEqual(tileBtnBefore.title, "Kiếm Khách Hành — Đang mở (bấm để tải lại)");
assert.strictEqual(byId("project-title").textContent, "Kiếm Khách Hành - Tập 1 Chương 1");

// Open project context menu and rename dialog with client validation error + user draft
dispatch(tileBtnBefore, "contextmenu", { clientX: 50, clientY: 60 });
assert.strictEqual(byId("project-context-menu").hidden, false);
assert.strictEqual(byId("project-context-rename-btn").textContent, "Đổi tên");

// Open rename dialog via menu click, clear input, submit to trigger client validation error
byId("project-context-rename-btn").click();
assert.strictEqual(byId("project-rename-dialog").open, true);
byId("project-rename-input").value = "   ";
dispatch(byId("project-rename-form"), "submit");
assert.strictEqual(byId("project-rename-error").hidden, false);
assert.strictEqual(byId("project-rename-error").textContent, "Tên dự án không được để trống.");
// Re-open context menu too (simulating open menu alongside open dialog state)
dispatch(tileBtnBefore, "contextmenu", { clientX: 50, clientY: 60 });
// Put user's unsaved draft text into rename input & focus it
byId("project-rename-input").value = "Bản nháp chưa lưu";
byId("project-rename-input").focus();

const reqCountBeforeSwitch = requests.length;
const progResetsBefore = prog.resetCount;
const playerLoadBefore = moduleStats.playerLoadCount;
const playerClearBefore = moduleStats.playerClearCount;
const readerLoadBefore = moduleStats.readerLoadCount;

// LIVE SWITCH TO ENGLISH
window.StudioI18n.setLocale("en");

// 1. Synchronous UI updates (BEFORE any async fetch settles!)
assert.strictEqual(byId("project-list").children[0].children[0], tileBtnBefore, "Cached project row DOM must be reused");
assert.strictEqual(tileBtnBefore.title, "Kiếm Khách Hành — Open (click to reload)");
assert.strictEqual(byId("chapter-list").children[0], ch1WrapBefore, "Cached chapter row DOM must be reused");
assert.strictEqual(ch1WrapBefore.querySelector(".chapter-item-num").textContent, "Chapter 1");
assert.strictEqual(ch1WrapBefore.querySelector(".chapter-item-title").textContent, "Chapter 1: Khởi Hành");
assert.strictEqual(ch1WrapBefore.querySelector(".chapter-item-meta").textContent, "1 word · MP3 ready");
assert.strictEqual(byId("chapter-list").children[1].querySelector(".chapter-excluded-badge").textContent, "Skipped");
assert.strictEqual(byId("chapter-list").children[1].querySelector(".chapter-inclusion-btn").textContent, "Include again");
assert.strictEqual(byId("chapter-list").children[1].querySelector(".chapter-inclusion-btn").getAttribute("aria-label"), "Include Chapter 2 again: Đêm Mưa");
assert.strictEqual(byId("project-title").textContent, "Kiếm Khách Hành - Volume 1 Chapter 1");
assert.strictEqual(byId("reader-subtitle").textContent, "Chapter 1: Chapter 1: Khởi Hành");
assert.strictEqual(byId("volume-select").children[0].textContent, "Volume 1: Quyển Nhất");
assert.strictEqual(byId("run-select").children[1].textContent, "Run #2 (main, active)");
assert.strictEqual(byId("open-audio-folder-btn").getAttribute("aria-label"), "Open local MP3 folder for the current project (1 MP3 file)");
assert.strictEqual(byId("job-status-text").textContent, "1 dialogue line is assigned to SYS_NARRATOR in Chapter 1: Khởi Hành.");
assert.strictEqual(byId("play-merged-btn").textContent, "Play merged MP3 (Quyển Nhất)");
assert.strictEqual(byId("create-upload-hint").textContent, "Supports .epub and text-based .pdf (up to 120 MB).");

// Phase strip tabs + active phase panel + progress (no VFX / no reset!)
const shadowTabs = strip.shadowRoot.querySelectorAll('button[role="tab"]');
assert.strictEqual(shadowTabs[0].textContent, "Analyze");
assert.strictEqual(shadowTabs[0].getAttribute("aria-label"), "Analyze — Done");
assert.strictEqual(shadowTabs[1].textContent, "Translate");
assert.strictEqual(byId("phase-panel-translate").querySelector(".phase-panel-title").textContent, "2. Translate");
assert.strictEqual(byId("phase-panel-translate").querySelector(".phase-panel-counts").textContent, "1/2 chapters · Volume 1: Quyển Nhất");
assert.strictEqual(byId("phase-panel-translate").querySelector(".phase-panel-rerun-btn").getAttribute("aria-label"), "Rerun this step only (2. Translate)");
assert.strictEqual(prog.getAttribute("label"), "Step 2 progress: Translate script");
assert.strictEqual(prog.getAttribute("done-label"), "Done ✓");
assert.strictEqual(prog.pct.textContent, "Done ✓");
assert.strictEqual(prog.resetCount, progResetsBefore, "Locale switch must NOT reset progress or fire VFX");

// Sidebar voice rows (role button uses count:1 -> "Assign voice"; phase tab uses "Assign voices")
const voiceRows = byId("voice-list").children;
assert.strictEqual(shadowTabs[2].textContent, "Assign voices");
assert.strictEqual(voiceRows[0].querySelector(".voice-action-btn").textContent, "Change voice");
assert.strictEqual(voiceRows[0].querySelector(".voice-action-btn").getAttribute("aria-label"), "Change voice for Người kể chuyện");
assert.strictEqual(voiceRows[1].querySelector(".voice-assigned").textContent, "No voice assigned");
assert.strictEqual(voiceRows[1].querySelector(".voice-desc").textContent, "Female · trầm ấm");
assert.strictEqual(voiceRows[1].querySelector(".voice-action-btn").textContent, "Assign voice");
assert.strictEqual(voiceRows[1].querySelector(".voice-action-btn").getAttribute("aria-label"), "Assign voice for Lý Bạch");

// Open context menu & open rename dialog stayed open, preserved focus & draft, re-localized error
assert.strictEqual(byId("project-context-menu").hidden, false);
assert.strictEqual(byId("project-context-rename-btn").textContent, "Rename");
assert.strictEqual(byId("project-context-delete-btn").textContent, "Delete project");
assert.strictEqual(byId("project-rename-dialog").open, true);
assert.strictEqual(byId("project-rename-input").value, "Bản nháp chưa lưu");
assert.strictEqual(document.activeElement, byId("project-rename-input"), "Focus inside open dialog must not be lost");
assert.strictEqual(byId("project-rename-error").textContent, "Project name cannot be empty.");

// No playback reset, no reader chapter reload, and NO duplicate module refresh calls on studio:localechange
assert.strictEqual(moduleStats.playerLoadCount, playerLoadBefore);
assert.strictEqual(moduleStats.playerClearCount, playerClearBefore);
assert.strictEqual(moduleStats.readerLoadCount, readerLoadBefore);
assert.strictEqual(moduleStats.readerRefreshLocaleCount, 0, "studio:localechange must not double-call reader.refreshLocale");
assert.strictEqual(moduleStats.playerRefreshLocaleCount, 0, "studio:localechange must not double-call player.refreshLocale");
assert.strictEqual(moduleStats.translationRefreshLocaleCount, 0, "studio:localechange must not double-call phase-translation.refreshLocale");
assert.strictEqual(moduleStats.voicesRefreshLocaleCount, 0, "studio:localechange must not double-call phase-voices.refreshLocale");

// Programmatic StoryAudiobookStudio.refreshLocale() without event still invokes module hooks
window.StoryAudiobookStudio.refreshLocale();
assert.strictEqual(moduleStats.readerRefreshLocaleCount, 1);
assert.strictEqual(moduleStats.playerRefreshLocaleCount, 1);
assert.strictEqual(moduleStats.translationRefreshLocaleCount, 1);
assert.strictEqual(moduleStats.voicesRefreshLocaleCount, 1);

await flush();
const postSwitchReqs = requests.slice(reqCountBeforeSwitch);
assert.ok(postSwitchReqs.every((r) => r.method === "GET"), "Locale switch must never send mutation POST/PATCH/DELETE requests");
assert.ok(postSwitchReqs.every((r) => r.localeHeader === "en"), "Post-switch GETs must carry X-Studio-Locale: en");

// Verify pluralization for >1 MP3 & >1 dialogue issues
st.currentMp3Count = 3;
st.currentDialogueCount = 4;
window.StudioI18n.setLocale("vi");
await flush();
window.StudioI18n.setLocale("en");
await flush();
assert.strictEqual(byId("open-audio-folder-btn").getAttribute("aria-label"), "Open local MP3 folder for the current project (3 MP3 files)");
assert.strictEqual(byId("job-status-text").textContent, "4 dialogue lines are assigned to SYS_NARRATOR in Chapter 1: Khởi Hành.");

// Verify mutation in flight keeps result & ownership across a locale switch!
byId("project-rename-input").value = "Kiếm Khách Mới";
dispatch(byId("project-rename-form"), "submit");
await flush();
assert.ok(typeof st.renameDeferred === "function", "Expected in-flight PATCH /api/projects/proj-1");
// Switch locale EN -> VI while PATCH is still in flight
window.StudioI18n.setLocale("vi");
st.renameDeferred({ id: "proj-1", title: "Kiếm Khách Mới" });
await flush();
assert.strictEqual(byId("project-rename-dialog").open, false, "Completed rename mutation must still close dialog");
assert.strictEqual(byId("toast-banner").textContent, 'Đã đổi tên dự án thành "Kiếm Khách Mới".');

// Verify stale /job poll fetched before locale switch does NOT overwrite active EN copy
st.activeJob = true;
// Reload active project so job polling schedules
byId("project-list").children[0].children[0].click();
await flush();
assert.ok(timers.length > 0, "Expected active job poll timer");
const pollPromise = timers[timers.length - 1].fn();
await flush();
assert.ok(typeof st.jobPollDeferred === "function", "Expected in-flight GET /job");
// Switch VI -> EN before old VI /job resolves
window.StudioI18n.setLocale("en");
await flush();
const enStatusBeforeStalePoll = byId("job-status-text").textContent;
assert.strictEqual(enStatusBeforeStalePoll, "Translating...");
// Resolve old VI /job response -> must be ignored!
st.jobPollDeferred({
  job: {
    active: true,
    status: "running",
    phase: "translate",
    volume_id: 1,
    job_id: "job-1",
    message: "TIN CŨ TIẾNG VIỆT KHÔNG ĐƯỢC GHI ĐÈ",
    progress_done: 1,
    progress_total: 2,
    changed_chapter_ids: [],
    updated_at: "2026-12-08T10:00:05Z",
  },
});
await pollPromise;
await flush();
assert.strictEqual(byId("job-status-text").textContent, "Translating...", "Stale /job response fetched before locale switch must not overwrite newer active EN copy");

window.__studioFixture.disposeAll();
assert.strictEqual(byId("toast-banner"), null, "Studio unmount after modal/body toast reparenting must remove #toast-banner cleanly");
"""

    part_c_setup_extra = r"""
window.__wsPartC = {
  heldViSettingsResolve: null,
  holdNextViSettings: false,
  heldExplicitResolve: null,
  heldAbortedResolve: null,
  postCallCount: 0,
  settingsReissueEnCount: 0,
};
const makeSettingsPayload = (loc) => ({
  ai: { global: {}, project: {} },
  tts: { engine: "vieneu", guidance: { vieneu: loc === "en" ? "EN guidance" : "VI guidance" }, profiles: {} },
  readiness: {
    all_configured: true,
    all_verified: false,
    components: [
      { key: "ai", state: "configured", state_label: loc === "en" ? "Configured" : "Đã cấu hình", detail: loc === "en" ? "EN AI detail" : "VI AI detail" },
      { key: "tts", state: "configured", state_label: loc === "en" ? "Configured" : "Đã cấu hình", detail: loc === "en" ? "EN TTS detail" : "VI TTS detail" },
      { key: "ffmpeg", state: "verified", state_label: loc === "en" ? "Verified" : "Đã xác minh", detail: loc === "en" ? "EN FFmpeg detail" : "VI FFmpeg detail" },
    ],
  },
  usage: { incoming: 0, outgoing: 0, total: 0, missing: 0, rows: [] },
  ffmpeg: { detail: loc === "en" ? "EN FFmpeg detail" : "VI FFmpeg detail" },
});
window.__ws.fetchOverride = async (url, opts, localeHeader) => {
  const st = window.__wsPartC;
  const method = (opts.method || "GET").toUpperCase();
  if (url.startsWith("/api/settings") && method === "GET") {
    if (localeHeader === "vi" && st.holdNextViSettings && !st.heldViSettingsResolve) {
      st.holdNextViSettings = false;
      return await new Promise((resolve) => {
        st.heldViSettingsResolve = () => resolve({
          ok: true,
          status: 200,
          json: async () => makeSettingsPayload("vi"),
        });
      });
    }
    if (localeHeader === "vi") {
      return { ok: true, status: 200, json: async () => makeSettingsPayload("vi") };
    }
    if (localeHeader === "en") {
      st.settingsReissueEnCount += 1;
      return { ok: true, status: 200, json: async () => makeSettingsPayload("en") };
    }
  }
  if (url === "/api/explicit-check") {
    return await new Promise((resolve) => {
      st.heldExplicitResolve = () => resolve({
        ok: true,
        status: 200,
        json: async () => ({ echoedLocale: localeHeader }),
      });
    });
  }
  if (url === "/api/abort-check") {
    return await new Promise((resolve) => {
      st.heldAbortedResolve = () => resolve({
        ok: true,
        status: 200,
        json: async () => ({ echoedLocale: localeHeader }),
      });
    });
  }
  if (url === "/api/non-get-check" && method === "POST") {
    st.postCallCount += 1;
    return { ok: true, status: 200, json: async () => ({ echoedLocale: localeHeader, count: st.postCallCount }) };
  }
  return null;
};
"""

    part_c_test_js = r"""
const { assert, flush, byId } = window.__studioTest;
const { moduleStats } = window.__ws;
const st = window.__wsPartC;
await flush();

const apiRequest = moduleStats.capturedApiRequest;
assert.strictEqual(typeof apiRequest, "function");

// 1. Reproduce Settings › Refresh held in VI -> switch to EN -> release VI -> stays EN!
byId("open-setup-btn").click();
await flush();
assert.strictEqual(byId("settings-page").hidden, false, "Settings page must be visible");
assert.strictEqual(byId("studio").hidden, true, "Studio must be hidden while Settings page is open");
st.holdNextViSettings = true;
byId("setup-refresh-btn").click();
await flush();
assert.strictEqual(typeof st.heldViSettingsResolve, "function", "Expected held VI GET /api/settings");

window.StudioI18n.setLocale("en");
await flush();
assert.strictEqual(byId("settings-ai-detail").textContent, "EN AI detail");
const enCountBeforeRelease = st.settingsReissueEnCount;

// Release the held VI fetch -> apiRequestWithStatus must reissue with EN, NEVER reverting settings-ai-detail to VI
st.heldViSettingsResolve();
await flush();
assert.strictEqual(st.settingsReissueEnCount, enCountBeforeRelease + 1, "Held VI GET /api/settings must be reissued in EN");
assert.strictEqual(byId("settings-ai-detail").textContent, "EN AI detail", "Dynamic settings-ai-detail must remain EN");

// 2. Explicit X-Studio-Locale header is NEVER overridden or reissued on switch
const explicitPromise = apiRequest("/api/explicit-check", { headers: { "X-Studio-Locale": "en" } });
await flush();
window.StudioI18n.setLocale("vi");
st.heldExplicitResolve();
const explicitRes = await explicitPromise;
assert.strictEqual(explicitRes.echoedLocale, "en", "Explicit X-Studio-Locale must never be overridden or reissued");

// 3. Aborted implicit-locale GET is NEVER reissued and throws AbortError
const ac = new AbortController();
const abortedPromise = apiRequest("/api/abort-check", { signal: ac.signal });
await flush();
window.StudioI18n.setLocale("en");
ac.abort();
st.heldAbortedResolve();
let abortCaught = null;
try {
  await abortedPromise;
} catch (e) {
  abortCaught = e;
}
assert.ok(abortCaught && abortCaught.name === "AbortError", "Aborted GET must reject with AbortError without reissuing");

// 4. Non-GET mutation is NEVER replayed even if locale changes mid-flight
const postPromise = apiRequest("/api/non-get-check", { method: "POST" });
window.StudioI18n.setLocale("vi");
const postRes = await postPromise;
assert.strictEqual(st.postCallCount, 1, "Non-GET mutation must never be replayed");
assert.strictEqual(postRes.echoedLocale, "en");

window.__studioFixture.disposeAll();
assert.strictEqual(byId("toast-banner"), null, "Studio unmount after Settings toast reparenting must remove #toast-banner cleanly");
"""

    run_studio_browser_unit(
        session_label="studio-i18n-workspace-unit",
        tmp_path=tmp_path,
        cases=[
            {
                "name": "standalone-vi-fallback",
                "bodyMode": "index",
                "postReactSetupJs": shared_setup_template + "\nawait window.__wsMount({ withI18n: false });",
                "testJs": part_a_test_js,
            },
            {
                "name": "live-locale-switch-and-races",
                "bodyMode": "index",
                "postReactSetupJs": (
                    shared_setup_template
                    + "\n"
                    + part_b_setup_extra
                    + "\nawait window.__wsMount({ withI18n: true });"
                ),
                "testJs": part_b_test_js,
            },
            {
                "name": "api-request-locale-guards",
                "bodyMode": "index",
                "postReactSetupJs": (
                    shared_setup_template
                    + "\n"
                    + part_c_setup_extra
                    + "\nawait window.__wsMount({ withI18n: true });"
                ),
                "testJs": part_c_test_js,
            },
        ],
    )
