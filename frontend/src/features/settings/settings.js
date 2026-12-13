import {
  SETTINGS_VALID_TABS,
  TTS_INSTALL_ENGINES,
  isCpuOnlyTtsEngine,
} from "../studio/constants.js";
import {
  clearAllSettingsFeedbackInModel,
  patchSettingsAiModel,
  patchSettingsOverviewModel,
  patchSettingsPageModel,
  patchSettingsTtsModel,
} from "./presentation/updaters.js";

export function createSettingsModule(ctx) {
  const { state, els, actions, core, notify } = ctx;

  function isSettingsPageVisible() {
    if (state.settingsPageVisible) return true;
    return Boolean(els.settingsPage && !els.settingsPage.hidden);
  }

  function normalizeSettingsTab(tabKey) {
    const normalized = tabKey === "ffmpeg" ? "tts" : String(tabKey || "").trim().toLowerCase();
    return SETTINGS_VALID_TABS.has(normalized) ? normalized : "ai";
  }

  function parseAppHash(rawHash) {
    const cleaned = String(rawHash ?? "")
      .replace(/^#/, "")
      .trim()
      .replace(/^\/+|\/+$/g, "")
      .toLowerCase();
    if (!cleaned || cleaned === "studio") {
      return { view: "studio", tab: null, explicitTab: false, subtarget: null, isAnchor: false };
    }
    if (cleaned === "reader-pane") {
      return { view: "studio", tab: null, explicitTab: false, subtarget: null, isAnchor: true };
    }
    if (cleaned === "settings-page" || cleaned === "settings-content") {
      return { view: "settings", tab: null, explicitTab: false, subtarget: null, isAnchor: true };
    }
    if (cleaned === "settings") {
      return { view: "settings", tab: null, explicitTab: false, subtarget: null, isAnchor: false };
    }
    if (cleaned.startsWith("settings/")) {
      const segment = cleaned.slice("settings/".length).split("/")[0] || "";
      if (segment === "ffmpeg") {
        return { view: "settings", tab: "tts", explicitTab: true, subtarget: "ffmpeg", isAnchor: false };
      }
      if (SETTINGS_VALID_TABS.has(segment)) {
        return { view: "settings", tab: segment, explicitTab: true, subtarget: null, isAnchor: false };
      }
      return { view: "settings", tab: null, explicitTab: false, subtarget: null, isAnchor: false };
    }
    return { view: "studio", tab: null, explicitTab: false, subtarget: null, isAnchor: true };
  }

  function buildSettingsHash(tab = null) {
    const normalized = tab === "ffmpeg" ? "tts" : String(tab || "").trim().toLowerCase();
    if (normalized && SETTINGS_VALID_TABS.has(normalized)) {
      return `#settings/${normalized}`;
    }
    return "#settings";
  }

  function buildStudioUrl() {
    const win = core.getWin();
    if (!win || !win.location) return "/";
    const pathname = win.location.pathname || "/";
    const search = win.location.search || "";
    return `${pathname}${search}`;
  }

  function buildSettingsUrl(tab = null) {
    return `${buildStudioUrl()}${buildSettingsHash(tab)}`;
  }

  function readHistoryState() {
    const win = core.getWin();
    try {
      return win && win.history ? win.history.state : null;
    } catch (_err) {
      return null;
    }
  }

  function writeHistoryState(mode, nextState, nextUrl, fallbackHash = "") {
    const win = core.getWin();
    if (!win) return false;
    try {
      if (win.history && typeof win.history[mode] === "function") {
        win.history[mode](nextState, "", nextUrl);
        return true;
      }
    } catch (_err) {
      // Fallback below for restricted/mocked environments.
    }
    try {
      if (win.location && typeof win.location.hash === "string") {
        win.location.hash = fallbackHash;
        return true;
      }
    } catch (_err) {
      // Ignore in minimal stubs.
    }
    return false;
  }

  function canHistoryBackToStudio() {
    const win = core.getWin();
    const hs = readHistoryState();
    return Boolean(
      hs &&
      typeof hs === "object" &&
      hs.pageToken === state.navPageToken &&
      hs.studioRoute === "settings" &&
      hs.enteredFromStudio === true &&
      win &&
      win.history &&
      typeof win.history.back === "function",
    );
  }

  function syncSettingsTabInHistory(tabKey) {
    if (!isSettingsPageVisible()) return;
    const nextTab = normalizeSettingsTab(tabKey);
    const hs = readHistoryState();
    const enteredFromStudio = Boolean(
      hs && typeof hs === "object" && hs.pageToken === state.navPageToken && hs.enteredFromStudio === true,
    );
    writeHistoryState(
      "replaceState",
      {
        studioRoute: "settings",
        tab: nextTab,
        pageToken: state.navPageToken,
        enteredFromStudio,
      },
      buildSettingsUrl(nextTab),
      buildSettingsHash(nextTab),
    );
  }

  function syncViewAccessibilityMeta() {
    const inSettings = isSettingsPageVisible();
    const doc = core.getDoc();
    if (doc) {
      try {
        doc.title = inSettings
          ? core.t("Cài đặt — StoryAudiobook")
          : core.t("StoryAudiobook — Studio cục bộ");
      } catch (_err) {
        // Ignore read-only title stubs.
      }
      if (doc.body && doc.body.classList && typeof doc.body.classList.toggle === "function") {
        doc.body.classList.toggle("is-settings-page", inSettings);
      }
    }
  }

  function isElementVisiblyFocusable(node) {
    if (!node || node.isConnected === false || node.hidden || node.disabled) return false;
    if (typeof node.closest === "function" && node.closest("[hidden]")) return false;
    if (typeof node.getBoundingClientRect === "function") {
      const rect = node.getBoundingClientRect();
      if (rect && rect.width === 0 && rect.height === 0) return false;
    }
    return true;
  }

  function captureStudioReturnSnapshot(opener = null) {
    const doc = core.getDoc();
    const win = core.getWin();
    const activeEl = doc ? doc.activeElement : null;
    const trigger = opener || (activeEl && (!doc || activeEl !== doc.body) ? activeEl : null);
    return {
      opener: trigger,
      readerScrollTop: els.readerScroll ? (Number(els.readerScroll.scrollTop) || 0) : 0,
      chapterScrollTop: els.chapterListWrap ? (Number(els.chapterListWrap.scrollTop) || 0) : 0,
      outputScrollTop: els.outputPane ? (Number(els.outputPane.scrollTop) || 0) : 0,
      railScrollTop: els.railProjectsScroll ? (Number(els.railProjectsScroll.scrollTop) || 0) : 0,
      windowScrollX: win && typeof win.scrollX === "number" ? win.scrollX : 0,
      windowScrollY: win && typeof win.scrollY === "number" ? win.scrollY : 0,
    };
  }

  function restoreStudioReturnSnapshot(snapshot, { restoreFocus = true } = {}) {
    const win = core.getWin();
    const applyScrolls = () => {
      if (!snapshot) return;
      if (els.readerScroll) els.readerScroll.scrollTop = snapshot.readerScrollTop || 0;
      if (els.chapterListWrap) els.chapterListWrap.scrollTop = snapshot.chapterScrollTop || 0;
      if (els.outputPane) els.outputPane.scrollTop = snapshot.outputScrollTop || 0;
      if (els.railProjectsScroll) els.railProjectsScroll.scrollTop = snapshot.railScrollTop || 0;
      if (
        win &&
        typeof win.scrollTo === "function" &&
        ((snapshot.windowScrollX || 0) !== 0 || (snapshot.windowScrollY || 0) !== 0)
      ) {
        try {
          win.scrollTo(snapshot.windowScrollX || 0, snapshot.windowScrollY || 0);
        } catch (_err) {
          // Ignore in headless stubs.
        }
      }
    };

    applyScrolls();
    if (win && typeof win.requestAnimationFrame === "function") {
      win.requestAnimationFrame(() => {
        if (!state.disposed && !isSettingsPageVisible()) {
          applyScrolls();
          if (els.phaseStrip && typeof els.phaseStrip.go === "function" && Number.isFinite(els.phaseStrip.selected)) {
            els.phaseStrip.go(els.phaseStrip.selected, true);
          }
        }
      });
    }

    if (!restoreFocus) return;
    const candidates = [
      snapshot ? snapshot.opener : null,
      els.openSetupBtn,
      els.mobileSetupBtn,
      els.projectTitle,
      els.readerPane,
    ];
    for (const candidate of candidates) {
      if (isElementVisiblyFocusable(candidate)) {
        core.safeFocus(candidate);
        return;
      }
    }
    core.safeFocus(els.projectTitle || els.readerPane);
  }

  function closeOpenDialogsForViewSwitch({ includeOmni = false } = {}) {
    const studioDialogs = [
      els.createDialog,
      els.voiceDialog,
      els.consentDialog,
      els.uncertainDialog,
      els.projectRenameDialog,
      els.projectDeleteDialog,
    ];
    if (els.projectImportDialog && els.projectImportDialog.open && !state.importSubmitBusy) {
      actions.closeProjectImportDialog({ restoreFocus: false });
    }
    for (const dlg of studioDialogs) {
      if (dlg && dlg.open) {
        if (dlg === els.voiceDialog) {
          actions.cancelPendingVoiceDialogClose();
          state.pendingVoiceRole = null;
        } else if (dlg === els.consentDialog) {
          state.pendingConsent = null;
        } else if (dlg === els.uncertainDialog) {
          state.pendingUncertain = null;
        } else if (dlg === els.projectRenameDialog) {
          state.pendingRenameProject = null;
        } else if (dlg === els.projectDeleteDialog) {
          state.pendingDeleteProject = null;
        }
        core.closeModalAndRestoreFocus(dlg, { restoreFocus: false });
      }
    }
    if (includeOmni && els.omniAddVoiceDialog && els.omniAddVoiceDialog.open && !state.omniAddVoiceBusy) {
      actions.closeOmniAddVoiceDialog({ restoreFocus: false });
    }
    if (includeOmni && els.omniDeleteVoiceDialog && els.omniDeleteVoiceDialog.open && !state.omniDeleteVoiceBusy) {
      actions.closeOmniDeleteVoiceDialog({ restoreFocus: false });
    }
    const batch = core.batchApi();
    if (
      includeOmni &&
      batch &&
      typeof batch.isOpen === "function" &&
      batch.isOpen() &&
      !actions.isOmniBatchBusy()
    ) {
      batch.close({ restoreFocus: false });
    }
  }

  function enterSettingsPageView({
    preferredTab = null,
    subtarget = null,
    opener = null,
    syncHistory = "push",
    focusPage = true,
  } = {}) {
    if (!els.settingsPage) return;
    const effectiveSubtarget = subtarget || (preferredTab === "ffmpeg" ? "ffmpeg" : null);
    const hasExplicitTab = Boolean(preferredTab);
    const explicitNormTab = hasExplicitTab ? normalizeSettingsTab(preferredTab) : null;

    actions.closeProjectContextMenu({ restoreFocus: false });
    actions.closeDrawers({ restoreFocus: false });
    closeOpenDialogsForViewSwitch({ includeOmni: false });

    const wasVisible = isSettingsPageVisible();
    if (!wasVisible) {
      resetAllSettingsDrafts();
      if (state.settingsSavedTtsEngine) loadTtsEngineFields(state.settingsSavedTtsEngine);
      state.settingsData = null;
      state.settingsProjectId = state.selectedProjectId || null;
      state.settingsProjectRunNumber = resolveSettingsProjectRunNumber(null, state.settingsProjectId);
      state.settingsScope = state.settingsProjectId ? "project" : "global";
      state.settingsFormTarget = {
        scope: state.settingsScope,
        projectId: state.settingsScope === "project" ? state.settingsProjectId : null,
        runNumber: state.settingsScope === "project" ? state.settingsProjectRunNumber : null,
      };
      state.settingsReturnSnapshot = syncHistory === "replace" ? null : captureStudioReturnSnapshot(opener);
      state.settingsPageVisible = true;
      state.settingsUserSelectedTab = hasExplicitTab;
      patchSettingsPageModel(ctx.settingsPresentation, {
        visible: true,
        saveDisabled: true,
      });
      notify();
      syncViewAccessibilityMeta();
      core.syncToastHost();

      if (syncHistory === "push") {
        writeHistoryState(
          "pushState",
          {
            studioRoute: "settings",
            tab: explicitNormTab,
            pageToken: state.navPageToken,
            enteredFromStudio: true,
          },
          buildSettingsUrl(explicitNormTab),
          buildSettingsHash(explicitNormTab),
        );
      } else if (syncHistory === "replace") {
        writeHistoryState(
          "replaceState",
          {
            studioRoute: "settings",
            tab: explicitNormTab,
            pageToken: state.navPageToken,
            enteredFromStudio: false,
          },
          buildSettingsUrl(explicitNormTab),
          buildSettingsHash(explicitNormTab),
        );
      }

      const initialTab = explicitNormTab || state.settingsTab || "ai";
      setSettingsTab(effectiveSubtarget === "ffmpeg" ? "ffmpeg" : initialTab, { syncRoute: false });
      if (els.settingsContent && effectiveSubtarget !== "ffmpeg") {
        els.settingsContent.scrollTop = 0;
      }

      const win = core.getWin();
      if (win && typeof win.requestAnimationFrame === "function") {
        win.requestAnimationFrame(() => {
          if (!state.disposed && isSettingsPageVisible() && els.settingsTabs && typeof els.settingsTabs._selectByKey === "function") {
            els.settingsTabs._selectByKey(state.settingsTab || "ai", { user: false, focusTab: false });
          }
        });
      }

      if (focusPage) {
        core.safeFocus(els.setupTitle || els.settingsPage);
      }
      return;
    }

    if (hasExplicitTab) {
      state.settingsUserSelectedTab = true;
      setSettingsTab(effectiveSubtarget === "ffmpeg" ? "ffmpeg" : explicitNormTab, {
        syncRoute: syncHistory !== "none",
      });
    }
  }

  function leaveSettingsPageView({ restoreFocus = true, syncHistory = "auto" } = {}) {
    if (!isSettingsPageVisible()) return;
    state.settingsLoadSeq += 1;
    actions.stopSettingsVoicePreview({ clearError: true });
    clearInMemorySettingsSecrets();
    closeOpenDialogsForViewSwitch({ includeOmni: true });

    const snapshot = state.settingsReturnSnapshot;
    state.settingsReturnSnapshot = null;

    state.settingsPageVisible = false;
    patchSettingsPageModel(ctx.settingsPresentation, { visible: false });
    notify();
    syncViewAccessibilityMeta();
    core.syncToastHost();
    restoreStudioReturnSnapshot(snapshot, { restoreFocus });

    const win = core.getWin();
    if (syncHistory === "auto") {
      if (canHistoryBackToStudio()) {
        try {
          win.history.back();
        } catch (_err) {
          writeHistoryState(
            "pushState",
            { studioRoute: "studio", pageToken: state.navPageToken },
            buildStudioUrl(),
            "",
          );
        }
      } else {
        writeHistoryState(
          "pushState",
          { studioRoute: "studio", pageToken: state.navPageToken },
          buildStudioUrl(),
          "",
        );
      }
    }
  }

  function handleLocationRouteChange() {
    if (state.disposed) return;
    const win = core.getWin();
    const rawHash = win && win.location ? win.location.hash : "";
    const route = parseAppHash(rawHash);
    if (route.isAnchor) return;

    if (route.view === "settings") {
      const targetTab = route.subtarget || route.tab;
      if (!isSettingsPageVisible()) {
        openSettingsPage(targetTab, { syncHistory: "none", focusPage: true }).catch(() => {});
      } else if (targetTab) {
        state.settingsUserSelectedTab = true;
        setSettingsTab(targetTab, { syncRoute: false });
      }
      return;
    }

    if (isSettingsPageVisible()) {
      leaveSettingsPageView({ restoreFocus: true, syncHistory: "none" });
    }
  }

  function setSettingsTab(tabKey, { syncRoute = false, subtarget = null } = {}) {
    const effectiveSubtarget = subtarget || (tabKey === "ffmpeg" ? "ffmpeg" : null);
    const nextTab = normalizeSettingsTab(tabKey);
    const prevTab = state.settingsTab;
    state.settingsTab = nextTab;
    patchSettingsPageModel(ctx.settingsPresentation, (prev) => ({
      tab: nextTab,
      tabSyncSeq: prev.tabSyncSeq + 1,
    }));
    notify();
    if (prevTab === "tts" && nextTab !== "tts") {
      actions.stopSettingsVoicePreview({ clearError: true });
    }
    if (syncRoute && isSettingsPageVisible()) {
      syncSettingsTabInHistory(nextTab);
    }
    if (nextTab === "tts") {
      actions.renderSettingsTtsInstall();
      actions.maybeFetchTtsInstallForSettings(state.settingsTtsEngine);
      actions.renderSettingsVoiceLibrary();
      const targetEngine = state.settingsTtsEngineDirty || state.settingsData || state.settingsSavedTtsEngine
        ? actions.getSettingsDraftTtsEngine()
        : "";
      actions.ensureVoiceCatalogLoaded(targetEngine).catch(() => {});
    }
    if (effectiveSubtarget === "ffmpeg" && els.settingsProbeFfmpegBtn && typeof els.settingsProbeFfmpegBtn.scrollIntoView === "function") {
      try {
        els.settingsProbeFfmpegBtn.scrollIntoView({ behavior: "auto", block: "nearest" });
      } catch (_err) {
        els.settingsProbeFfmpegBtn.scrollIntoView();
      }
    }
  }

  function setSettingsBusy(busy) {
    state.settingsBusy = Boolean(busy);
    patchSettingsPageModel(ctx.settingsPresentation, {
      busy: state.settingsBusy,
      saveDisabled: state.settingsBusy || !state.settingsData,
    });
    notify();
    actions.renderSettingsOmniVoiceDetail();
    actions.renderSettingsVoicePreviewControls();
  }

  function normalizePositiveRunNumber(value) {
    return Number.isInteger(value) && value > 0 ? value : null;
  }

  function resolveSettingsProjectRunNumber(data, fallbackProjectId = null) {
    const pid = (data && data.project && data.project.id) || fallbackProjectId || null;
    if (!pid) return null;
    if (data && data.project && data.project.id === pid) {
      const fromSettings = normalizePositiveRunNumber(data.project.active_run_number);
      if (fromSettings !== null) return fromSettings;
    }
    if (state.projectDetail && state.projectDetail.id === pid) {
      const fromDetail = normalizePositiveRunNumber(state.projectDetail.active_run_number);
      if (fromDetail !== null) return fromDetail;
    }
    return null;
  }

  function makeProjectAiDraftKey(projectId, runNumber) {
    const pid = typeof projectId === "string" ? projectId.trim() : "";
    if (!pid) return null;
    const run = normalizePositiveRunNumber(runNumber);
    return run !== null ? `${pid}\u0000run:${run}` : `${pid}\u0000run:unpinned`;
  }

  function getActiveProjectDraftIdentity() {
    const formTarget = state.settingsFormTarget;
    const projectId = (
      formTarget && formTarget.scope === "project" && formTarget.projectId
    )
      ? formTarget.projectId
      : (state.settingsProjectId || null);
    const runNumber = (
      formTarget && formTarget.scope === "project" && formTarget.projectId === projectId
    )
      ? normalizePositiveRunNumber(formTarget.runNumber)
      : normalizePositiveRunNumber(state.settingsProjectRunNumber);
    return { projectId, runNumber };
  }

  function getAiDraftBucket(
    scope,
    projectId = state.settingsProjectId,
    { create = false, runNumber = state.settingsProjectRunNumber } = {},
  ) {
    if (scope === "project" && projectId) {
      const key = makeProjectAiDraftKey(projectId, runNumber);
      if (!key) return null;
      if (!state.settingsAiDrafts.projects[key] && create) {
        state.settingsAiDrafts.projects[key] = {
          projectId,
          runNumber: normalizePositiveRunNumber(runNumber),
          dirty: new Set(),
          values: {},
          apiKey: "",
          apiKeyEndpoint: "",
          clearApiKey: false,
          clearApiKeyEndpoint: "",
          dirtyApiKey: false,
        };
      }
      return state.settingsAiDrafts.projects[key] || null;
    }
    if (!state.settingsAiDrafts.global && create) {
      state.settingsAiDrafts.global = {
        dirty: new Set(),
        values: {},
        apiKey: "",
        apiKeyEndpoint: "",
        clearApiKey: false,
        clearApiKeyEndpoint: "",
        dirtyApiKey: false,
      };
    }
    return state.settingsAiDrafts.global || null;
  }

  function clearInMemorySettingsSecrets() {
    patchSettingsAiModel(ctx.settingsPresentation, (prev) => ({
      secretSyncSeq: prev.secretSyncSeq + 1,
      values: Object.freeze({
        ...prev.values,
        apiKey: "",
        clearApiKey: false,
        apiKeyDisabled: false,
      }),
    }));
    if (state.settingsAiDrafts.global) {
      Object.assign(state.settingsAiDrafts.global, {
        apiKey: "",
        apiKeyEndpoint: "",
        clearApiKey: false,
        clearApiKeyEndpoint: "",
        dirtyApiKey: false,
      });
    }
    for (const key of Object.keys(state.settingsAiDrafts.projects)) {
      const b = state.settingsAiDrafts.projects[key];
      if (b) {
        Object.assign(b, {
          apiKey: "",
          apiKeyEndpoint: "",
          clearApiKey: false,
          clearApiKeyEndpoint: "",
          dirtyApiKey: false,
        });
      }
    }
  }

  function resetAllSettingsDrafts() {
    state.settingsAiDrafts = { global: null, projects: {} };
    state.settingsTtsDrafts = {};
    state.settingsTtsEngineDirty = false;
    clearInMemorySettingsSecrets();
  }

  function markAiFieldDirty(fieldName, value) {
    const scope = state.settingsScope;
    const target = getActiveProjectDraftIdentity();
    const bucket = getAiDraftBucket(scope, target.projectId, {
      create: true,
      runNumber: target.runNumber,
    });
    if (!bucket) return;
    if (fieldName === "base_url") {
      const nextNorm = core.normalizeEndpoint(value);
      let secretsReset = false;
      if (bucket.apiKey && bucket.apiKeyEndpoint && bucket.apiKeyEndpoint !== nextNorm) {
        bucket.apiKey = "";
        bucket.apiKeyEndpoint = "";
        secretsReset = true;
      }
      if (bucket.clearApiKey && bucket.clearApiKeyEndpoint && bucket.clearApiKeyEndpoint !== nextNorm) {
        bucket.clearApiKey = false;
        bucket.clearApiKeyEndpoint = "";
        secretsReset = true;
      }
      if (secretsReset) {
        patchSettingsAiModel(ctx.settingsPresentation, (prev) => ({
          secretSyncSeq: prev.secretSyncSeq + 1,
          values: Object.freeze({
            ...prev.values,
            apiKey: bucket.apiKey,
            clearApiKey: bucket.clearApiKey,
            apiKeyDisabled: Boolean(bucket.clearApiKey),
          }),
        }));
      }
      bucket.dirtyApiKey = Boolean(bucket.clearApiKey || bucket.apiKey);
    }
    bucket.dirty.add(fieldName);
    bucket.values[fieldName] = value;
  }

  function markAiSecretDirty() {
    const scope = state.settingsScope;
    const target = getActiveProjectDraftIdentity();
    const bucket = getAiDraftBucket(scope, target.projectId, {
      create: true,
      runNumber: target.runNumber,
    });
    if (!bucket) return;
    const clearChecked = Boolean(els.settingsClearApiKey && els.settingsClearApiKey.checked);
    const typedKey = clearChecked ? "" : String((els.settingsApiKey && els.settingsApiKey.value) || "");
    const currentNormEndpoint = core.normalizeEndpoint(els.settingsBaseUrl ? els.settingsBaseUrl.value : "");
    bucket.clearApiKey = clearChecked;
    bucket.clearApiKeyEndpoint = clearChecked ? currentNormEndpoint : "";
    bucket.apiKey = typedKey;
    bucket.apiKeyEndpoint = typedKey ? currentNormEndpoint : "";
    bucket.dirtyApiKey = Boolean(clearChecked || typedKey);
    patchSettingsAiModel(ctx.settingsPresentation, (prev) => {
      const clearedNow = clearChecked && !prev.values.clearApiKey;
      return {
        ...(clearedNow ? { secretSyncSeq: prev.secretSyncSeq + 1 } : {}),
        values: Object.freeze({
          ...prev.values,
          clearApiKey: clearChecked,
          apiKeyDisabled: clearChecked,
          ...(clearChecked ? { apiKey: "" } : {}),
        }),
      };
    });
  }

  function getTtsDraftBucket(engine, { create = false } = {}) {
    if (!engine) return null;
    if (!state.settingsTtsDrafts[engine] && create) {
      state.settingsTtsDrafts[engine] = { dirty: new Set(), python: "", model: "", device: "cpu", hf_cache: "" };
    }
    return state.settingsTtsDrafts[engine] || null;
  }

  function markTtsFieldDirty(fieldName, value) {
    const eng = state.settingsTtsEngine || (els.settingsTtsEngine && els.settingsTtsEngine.value) || "vieneu";
    const bucket = getTtsDraftBucket(eng, { create: true });
    if (!bucket) return;
    bucket.dirty.add(fieldName);
    bucket[fieldName] = value;
  }

  function resolveTtsEngineGuidance(data, engine) {
    const norm = actions.normalizeTtsEngine(engine) || "vieneu";
    const fromServer = data && data.tts && data.tts.guidance && typeof data.tts.guidance[norm] === "string"
      ? data.tts.guidance[norm].trim()
      : "";
    if (fromServer) return fromServer;
    if (norm === "espeak") {
      return core.t(
        "eSpeak NG chạy cục bộ hoàn toàn trên CPU (không cần GPU/CUDA hay bộ nhớ đệm VieNeu), hỗ trợ giọng formant ngoại tuyến đa ngôn ngữ.",
      );
    }
    if (norm === "supertonic") {
      return core.t(
        "Supertonic 3 chạy cục bộ trên CPU chỉ cho tiếng Anh (không cần GPU/CUDA hay bộ nhớ đệm VieNeu).",
      );
    }
    return "";
  }

  function rememberCurrentTtsDraft() {
    const eng = state.settingsTtsEngine;
    if (!eng) return;
    const bucket = getTtsDraftBucket(eng, { create: true });
    if (!bucket) return;
    bucket.python = (els.settingsTtsPython.value || "").trim();
    bucket.model = (els.settingsTtsModel.value || "").trim();
    bucket.device = isCpuOnlyTtsEngine(eng) ? "cpu" : (els.settingsTtsDevice.value === "cuda" ? "cuda" : "cpu");
    bucket.hf_cache = eng === "vieneu" ? (els.settingsTtsHfCache.value || "").trim() : "";
  }

  function loadTtsEngineFields(engine) {
    const data = state.settingsData;
    const validEngine = actions.normalizeTtsEngine(engine) || "vieneu";
    const prevEngine = state.settingsTtsEngine;
    state.settingsTtsEngine = validEngine;
    if (prevEngine && prevEngine !== validEngine) {
      actions.stopSettingsVoicePreview({ clearError: true });
    }
    const fallback = (data && data.tts && data.tts.profiles && data.tts.profiles[validEngine]) || {
      python: "", model: "", device: "cpu", hf_cache: "",
    };
    const draft = state.settingsTtsDrafts[validEngine];
    const dirty = draft && draft.dirty instanceof Set ? draft.dirty : new Set();
    const pythonVal = dirty.has("python") ? (draft.python || "") : (fallback.python || "");
    const modelVal = dirty.has("model") ? (draft.model || "") : (fallback.model || "");
    const dev = dirty.has("device") ? draft.device : fallback.device;
    const cpuOnly = isCpuOnlyTtsEngine(validEngine);
    const deviceVal = cpuOnly ? "cpu" : (dev === "cuda" ? "cuda" : "cpu");
    const hf = dirty.has("hf_cache") ? draft.hf_cache : fallback.hf_cache;
    const hfCacheVal = validEngine === "vieneu" ? (hf || "") : "";

    patchSettingsTtsModel(ctx.settingsPresentation, (prev) => ({
      engine: validEngine,
      engineSyncSeq: prev.engineSyncSeq + 1,
      fieldsSyncSeq: prev.fieldsSyncSeq + 1,
      hfCacheHidden: validEngine !== "vieneu",
      hfCacheDisabled: validEngine !== "vieneu",
      deviceDisabled: cpuOnly,
      guidance: resolveTtsEngineGuidance(data, validEngine),
      licenseNoteHidden: validEngine !== "supertonic",
      values: Object.freeze({
        python: pythonVal,
        model: modelVal,
        hfCache: hfCacheVal,
        device: deviceVal,
      }),
    }));
    notify();
    actions.renderSettingsVoiceLibrary();
  }

  function renderSettingsScopeHints() {
    const data = state.settingsData;
    if (!data) return;
    const hasProject = Boolean(data.project && data.project.id);
    const effectiveScope = hasProject && state.settingsScope === "project" ? "project" : "global";

    const scopeProjectLabel = hasProject
      ? core.t("Dự án: {title}", { title: data.project.title })
      : core.t("Dự án hiện tại");

    const ai = (effectiveScope === "project" ? data.ai : data.global_ai) || {};
    const apiKeySaved = Boolean(ai && ai.has_api_key);
    const apiKeyBadgeText = apiKeySaved
      ? core.t("Đã lưu trong Credential Manager")
      : core.t("Chưa lưu khóa");
    const apiKeyBadgeClass = apiKeySaved ? "field-badge is-saved" : "field-badge";
    const apiKeyPlaceholder = apiKeySaved
      ? core.t("Đã có khóa — để trống để giữ nguyên")
      : core.t("Nhập khóa API (tùy chọn với máy chủ cục bộ)");

    const projectBusy = Boolean(effectiveScope === "project" && data.project && data.project.job_active);
    let scopeHint = core.t("Áp dụng làm mặc định cho dự án mới.");
    if (effectiveScope === "project" && data.project) {
      if (data.project.ai_source === "project") {
        scopeHint = core.t("Dự án đang dùng cấu hình AI riêng.");
      } else if (data.project.ai_source === "global_default") {
        scopeHint = core.t("Đang kế thừa mặc định toàn máy.");
      } else {
        scopeHint = core.t("Dự án chưa có cấu hình AI.");
      }
    }

    const projectBusyNote = projectBusy
      ? core.t("Dự án đang chạy nền. Tạm dừng nếu muốn đổi cấu hình riêng, hoặc chọn Mặc định toàn máy.")
      : "";

    patchSettingsAiModel(ctx.settingsPresentation, {
      scopeProjectLabel,
      apiKeySaved,
      apiKeyBadgeText,
      apiKeyBadgeClass,
      apiKeyPlaceholder,
      scopeHint,
      projectBusyNote,
      projectBusyNoteHidden: !projectBusy,
    });
  }

  function applySettingsScope(scope) {
    const data = state.settingsData;
    if (!data) {
      const effectiveScope = state.settingsProjectId && scope === "project" ? "project" : "global";
      state.settingsScope = effectiveScope;
      state.settingsFormTarget = {
        scope: effectiveScope,
        projectId: effectiveScope === "project" ? state.settingsProjectId : null,
        runNumber: effectiveScope === "project" ? normalizePositiveRunNumber(state.settingsProjectRunNumber) : null,
      };
      notify();
      return;
    }
    const hasProject = Boolean(data.project && data.project.id);
    const effectiveScope = hasProject && scope === "project" ? "project" : "global";
    const activeProjectId = hasProject ? data.project.id : null;
    const activeRunNumber = hasProject ? resolveSettingsProjectRunNumber(data, activeProjectId) : null;
    state.settingsScope = effectiveScope;
    state.settingsProjectId = activeProjectId;
    state.settingsProjectRunNumber = activeRunNumber;
    state.settingsFormTarget = {
      scope: effectiveScope,
      projectId: effectiveScope === "project" ? activeProjectId : null,
      runNumber: effectiveScope === "project" ? activeRunNumber : null,
    };

    const ai = (effectiveScope === "project" ? data.ai : data.global_ai) || {};
    const draft = getAiDraftBucket(effectiveScope, activeProjectId, {
      create: false,
      runNumber: activeRunNumber,
    });
    const dirty = draft && draft.dirty instanceof Set ? draft.dirty : new Set();
    const pick = (key, fallbackVal) => (dirty.has(key) ? draft.values[key] : fallbackVal);

    const resolvedBaseUrl = pick("base_url", ai.base_url || "");
    const normResolvedBaseUrl = core.normalizeEndpoint(resolvedBaseUrl);
    const sameEndpoint = Boolean(
      draft && draft.apiKey && draft.apiKeyEndpoint && draft.apiKeyEndpoint === normResolvedBaseUrl,
    );
    const sameClearEndpoint = Boolean(
      draft &&
      draft.dirtyApiKey &&
      draft.clearApiKey &&
      (!draft.clearApiKeyEndpoint || draft.clearApiKeyEndpoint === normResolvedBaseUrl),
    );
    const clearChecked = sameClearEndpoint;

    let alsoGlobalHidden = true;
    let alsoGlobalChecked = false;
    if (effectiveScope === "project" && data.project) {
      alsoGlobalHidden = false;
      if (!dirty.has("also_global")) {
        alsoGlobalChecked = !(data.global_ai && (data.global_ai.base_url || data.global_ai.model));
      } else {
        alsoGlobalChecked = Boolean(draft.values.also_global);
      }
    }

    patchSettingsAiModel(ctx.settingsPresentation, (prev) => ({
      scopeBoxHidden: !hasProject,
      scope: effectiveScope,
      alsoGlobalHidden,
      alsoGlobalChecked,
      alsoGlobalSyncSeq: prev.alsoGlobalSyncSeq + 1,
      formSyncSeq: prev.formSyncSeq + 1,
      secretSyncSeq: prev.secretSyncSeq + 1,
      values: Object.freeze({
        baseUrl: resolvedBaseUrl,
        model: pick("model", ai.model || ""),
        apiKey: (!clearChecked && sameEndpoint) ? draft.apiKey : "",
        clearApiKey: clearChecked,
        apiKeyDisabled: clearChecked,
        mode: pick("mode", ai.mode || "prompt"),
        reasoning: pick("reasoning_effort", ai.reasoning_effort || "medium"),
        concurrency: String(pick("chapter_concurrency", ai.chapter_concurrency || 3)),
        streaming: Boolean(pick("streaming", Boolean(ai.streaming))),
        inputRate: String(pick("input_rate", ai.input_rate !== undefined ? ai.input_rate : 0)),
        outputRate: String(pick("output_rate", ai.output_rate !== undefined ? ai.output_rate : 0)),
      }),
    }));
    notify();

    renderSettingsScopeHints();
  }

  function renderSettingsReadiness(readiness, usage, ffmpeg) {
    if (readiness) {
      const components = Array.isArray(readiness.components) ? readiness.components : [];
      const byKey = {};
      for (const comp of components) {
        if (comp && comp.key) byKey[comp.key] = comp;
      }
      patchSettingsOverviewModel(ctx.settingsPresentation, {
        summary: readiness.summary || "",
        note: readiness.setup_note || "",
        components: Object.freeze([...components]),
      });
      if (byKey.ai) {
        patchSettingsAiModel(ctx.settingsPresentation, {
          pillState: byKey.ai.state || "",
          pillLabel: byKey.ai.state_label || "",
          detail: byKey.ai.detail || "",
        });
      }
      if (byKey.tts || byKey.ffmpeg) {
        patchSettingsTtsModel(ctx.settingsPresentation, (prev) => ({
          ...(byKey.tts
            ? {
                pillState: byKey.tts.state || "",
                pillLabel: byKey.tts.state_label || "",
                detail: byKey.tts.detail || "",
              }
            : {}),
          ...(byKey.ffmpeg
            ? {
                ffmpeg: Object.freeze({
                  ...prev.ffmpeg,
                  pillState: byKey.ffmpeg.state || "",
                  pillLabel: byKey.ffmpeg.state_label || "",
                  detail: byKey.ffmpeg.detail || "",
                }),
              }
            : {}),
        }));
      }
    }

    if (ffmpeg) {
      patchSettingsTtsModel(ctx.settingsPresentation, (prev) => ({
        ffmpeg: Object.freeze({
          ...prev.ffmpeg,
          pillState: ffmpeg.state || "",
          pillLabel: ffmpeg.state_label || "",
          detail: ffmpeg.detail || "",
          installCommand: ffmpeg.install_command || "winget install Gyan.FFmpeg",
          installHidden: ffmpeg.state !== "missing",
        }),
      }));
    }

    if (usage) {
      const missingCount = Number(usage.missing || 0);
      const baseTotals = core.t("Vào: {incoming} · Ra: {outgoing} · Tổng: {total}", {
        incoming: core.uiNumber(Number(usage.incoming || 0)),
        outgoing: core.uiNumber(Number(usage.outgoing || 0)),
        total: core.uiNumber(Number(usage.total || 0)),
      });
      const missingText = missingCount > 0
        ? core.t(" · {count} yêu cầu thiếu số liệu", { count: missingCount })
        : "";
      const usageTotalsText = usage.error ? usage.error : `${baseTotals}${missingText}`;
      const rows = Array.isArray(usage.rows) ? usage.rows : [];
      const formattedRows = rows.map((row, idx) => ({
        key: `${row.kind || "row"}-${idx}`,
        kind: row.kind || "",
        requestsText: core.uiNumber(Number(row.requests || 0)),
        incomingText: core.uiNumber(Number(row.incoming || 0)),
        outgoingText: core.uiNumber(Number(row.outgoing || 0)),
        totalText: core.uiNumber(Number(row.total || 0)),
      }));
      patchSettingsOverviewModel(ctx.settingsPresentation, {
        usageTotalsText,
        usageRowsHidden: formattedRows.length === 0,
        usageRows: Object.freeze(formattedRows),
      });
    }
  }

  function hydrateSettingsPage(
    data,
    { preferredTab = null, preserveScope = false, preserveDrafts = false, initialOpen = false, syncRoute = false } = {},
  ) {
    const prevProjectId = state.settingsProjectId;
    const prevRunNumber = normalizePositiveRunNumber(state.settingsProjectRunNumber);
    const prevProjectKey = makeProjectAiDraftKey(prevProjectId, prevRunNumber);
    const nextProjectId = data.project ? data.project.id : null;
    const nextRunNumber = resolveSettingsProjectRunNumber(data, nextProjectId);
    const nextProjectKey = makeProjectAiDraftKey(nextProjectId, nextRunNumber);
    const projectRunChanged = Boolean(
      prevProjectId &&
      nextProjectId &&
      prevProjectId === nextProjectId &&
      prevRunNumber !== null &&
      nextRunNumber !== null &&
      prevRunNumber !== nextRunNumber,
    );
    const projectTargetChanged = Boolean(prevProjectKey && prevProjectKey !== nextProjectKey);

    state.settingsData = data;
    state.settingsProjectId = nextProjectId;
    state.settingsProjectRunNumber = nextRunNumber;
    patchSettingsPageModel(ctx.settingsPresentation, {
      saveDisabled: state.settingsBusy,
      legacyMigrated: Boolean(data.migrated_from_legacy),
    });

    if (!preserveDrafts) {
      resetAllSettingsDrafts();
    } else if (projectTargetChanged) {
      for (const key of Object.keys(state.settingsAiDrafts.projects)) {
        if (key !== nextProjectKey) {
          delete state.settingsAiDrafts.projects[key];
        }
      }
    }

    const profiles = (data.tts && data.tts.profiles) || {};
    for (const eng of TTS_INSTALL_ENGINES) {
      const src = profiles[eng] || {};
      const existing = state.settingsTtsDrafts[eng];
      const dirty = existing && existing.dirty instanceof Set ? existing.dirty : new Set();
      state.settingsTtsDrafts[eng] = {
        dirty: preserveDrafts ? dirty : new Set(),
        python: preserveDrafts && dirty.has("python") ? existing.python : (src.python || ""),
        model: preserveDrafts && dirty.has("model") ? existing.model : (src.model || ""),
        device: isCpuOnlyTtsEngine(eng) ? "cpu" : (preserveDrafts && dirty.has("device") ? existing.device : (src.device || "cpu")),
        hf_cache: eng === "vieneu"
          ? (preserveDrafts && dirty.has("hf_cache") ? existing.hf_cache : (src.hf_cache || ""))
          : "",
      };
    }

    const nextScope = preserveScope ? state.settingsScope : (data.project ? "project" : "global");
    applySettingsScope(nextScope);

    const savedEngine = actions.normalizeTtsEngine(data.tts && data.tts.engine);
    if (savedEngine) {
      state.settingsSavedTtsEngine = savedEngine;
    }
    const nextEngine = preserveDrafts && state.settingsTtsEngineDirty
      ? state.settingsTtsEngine
      : (savedEngine || "vieneu");
    loadTtsEngineFields(nextEngine);
    const embeddedInstalls = (data.tts && data.tts.installs && typeof data.tts.installs === "object")
      ? data.tts.installs
      : null;
    const embeddedInstall = (data.tts && (data.tts.install || data.tts.tts_install)) || data.tts_install || null;
    if (embeddedInstalls) {
      for (const engKey of TTS_INSTALL_ENGINES) {
        if (embeddedInstalls[engKey] && typeof embeddedInstalls[engKey] === "object") {
          actions.ingestTtsInstallPayload(embeddedInstalls[engKey], { fallbackEngine: engKey });
        }
      }
    } else if (embeddedInstall && typeof embeddedInstall === "object") {
      if (embeddedInstall.engine || embeddedInstall.state) {
        actions.ingestTtsInstallPayload(embeddedInstall, { fallbackEngine: nextEngine });
      } else {
        for (const engKey of TTS_INSTALL_ENGINES) {
          if (embeddedInstall[engKey] && typeof embeddedInstall[engKey] === "object") {
            actions.ingestTtsInstallPayload(embeddedInstall[engKey], { fallbackEngine: engKey });
          }
        }
      }
    }
    renderSettingsReadiness(data.readiness, data.usage, data.ffmpeg);
    actions.renderSettingsTtsInstall();

    const ttsComp = ((data.readiness && data.readiness.components) || []).find((c) => c.key === "tts");
    if (!preserveDrafts || (initialOpen && !(els.settingsTtsAdvanced && els.settingsTtsAdvanced.open) && !state.settingsTtsEngineDirty)) {
      patchSettingsTtsModel(ctx.settingsPresentation, (prev) => ({
        advancedOpen: Boolean(ttsComp && ttsComp.state === "missing"),
        advancedOpenSeq: prev.advancedOpenSeq + 1,
      }));
    }

    if (preferredTab) {
      setSettingsTab(preferredTab, { syncRoute });
    } else if (initialOpen && !state.settingsUserSelectedTab) {
      if (data.readiness && !data.readiness.all_configured) {
        const missingKey = (data.readiness.components || []).find((c) => c.state === "missing");
        setSettingsTab(
          missingKey && (missingKey.key === "tts" || missingKey.key === "ffmpeg") ? "tts" : "ai",
          { syncRoute: false },
        );
      } else {
        setSettingsTab("ai", { syncRoute: false });
      }
    }
    notify();
    return {
      projectRunChanged,
      projectTargetChanged,
      activeRunNumber: nextRunNumber,
    };
  }

  async function openSettingsPage(
    preferredTab = null,
    { isRefresh = false, opener = null, syncHistory = "push", focusPage = true } = {},
  ) {
    if (state.disposed) return;
    if (!isRefresh) {
      clearAllSettingsFeedbackInModel(ctx.settingsPresentation);
      enterSettingsPageView({
        preferredTab,
        opener,
        syncHistory,
        focusPage,
      });
    } else if (!isSettingsPageVisible()) {
      return;
    }

    const reqSeq = ++state.settingsLoadSeq;
    const pid = state.selectedProjectId || (isRefresh ? state.settingsProjectId : null) || null;
    if (!state.settingsData && pid && !state.settingsProjectId) {
      state.settingsProjectId = pid;
      state.settingsProjectRunNumber = resolveSettingsProjectRunNumber(null, pid);
      if (!getAiDraftBucket("global")) {
        state.settingsScope = "project";
        state.settingsFormTarget = {
          scope: "project",
          projectId: pid,
          runNumber: state.settingsProjectRunNumber,
        };
      }
    }
    const query = pid ? `?project_id=${encodeURIComponent(pid)}` : "";
    try {
      const data = await actions.apiRequest(`/api/settings${query}`);
      if (state.disposed || reqSeq !== state.settingsLoadSeq || !isSettingsPageVisible()) return;
      const hydrated = hydrateSettingsPage(data, {
        preferredTab: isRefresh || state.settingsUserSelectedTab ? state.settingsTab : preferredTab,
        preserveScope: true,
        preserveDrafts: true,
        initialOpen: !isRefresh,
        syncRoute: false,
      });
      await actions.refreshStatus().catch(() => {});
      if (state.disposed) return;
      if (isRefresh && reqSeq === state.settingsLoadSeq && isSettingsPageVisible()) {
        if (hydrated && hydrated.projectRunChanged && state.settingsScope === "project") {
          core.setFooterStatus("", "info", {
            i18nKey:
              "Đã cập nhật theo phiên bản #{run}. Bản nháp chưa lưu của phiên bản trước không được áp dụng sang phiên bản mới.",
            i18nParams: { run: hydrated.activeRunNumber },
          });
        } else {
          core.setFooterStatus("", "info", { i18nKey: "Đã cập nhật trạng thái (giữ nguyên các ô bạn đang sửa)." });
        }
      }
    } catch (err) {
      if (state.disposed || reqSeq !== state.settingsLoadSeq || !isSettingsPageVisible()) return;
      const readiness = (state.projectDetail && state.projectDetail.readiness) || (state.status && state.status.readiness);
      renderSettingsReadiness(readiness, state.status && state.status.usage, null);
      if (err && err.message) {
        core.setFooterStatus(err.message, "error");
      } else {
        core.setFooterStatus("", "error", { i18nKey: "Không tải được cấu hình hiện tại." });
      }
    }
    if (state.disposed || reqSeq !== state.settingsLoadSeq || !isSettingsPageVisible()) return;
    if (state.settingsTab === "tts") {
      actions.renderSettingsTtsInstall();
      actions.maybeFetchTtsInstallForSettings(state.settingsTtsEngine, { force: isRefresh });
      if (isRefresh && actions.getSettingsDraftTtsEngine() === "omnivoice") {
        actions.invalidateOmniVoiceDetail();
      }
      actions.renderSettingsVoiceLibrary();
      actions.ensureVoiceCatalogLoaded(actions.getSettingsDraftTtsEngine(), { force: isRefresh }).catch(() => {});
    }
  }

  function collectAiFormValues() {
    return {
      base_url: (els.settingsBaseUrl.value || "").trim(),
      model: (els.settingsModel.value || "").trim(),
      mode: els.settingsMode.value || "prompt",
      streaming: Boolean(els.settingsStreaming.checked),
      reasoning_effort: els.settingsReasoning.value || "medium",
      chapter_concurrency: Number(els.settingsConcurrency.value || 3),
      input_rate: Number(els.settingsInputRate.value || 0),
      output_rate: Number(els.settingsOutputRate.value || 0),
      api_key: els.settingsClearApiKey.checked ? "" : (els.settingsApiKey.value || "").trim(),
      clear_api_key: Boolean(els.settingsClearApiKey.checked),
    };
  }

  function serializeTtsProfiles() {
    rememberCurrentTtsDraft();
    const out = {};
    for (const eng of TTS_INSTALL_ENGINES) {
      const d = state.settingsTtsDrafts[eng] || { python: "", model: "", device: "cpu", hf_cache: "" };
      out[eng] = {
        python: d.python || "",
        model: d.model || "",
        device: isCpuOnlyTtsEngine(eng) ? "cpu" : (d.device === "cuda" ? "cuda" : "cpu"),
        hf_cache: eng === "vieneu" ? (d.hf_cache || "") : "",
      };
    }
    return out;
  }

  function collectActiveTtsFormValues() {
    const profiles = serializeTtsProfiles();
    const eng = state.settingsTtsEngine || els.settingsTtsEngine.value || "vieneu";
    const draft = profiles[eng] || { python: "", model: "", device: "cpu", hf_cache: "" };
    return {
      engine: eng,
      python: draft.python,
      model: draft.model,
      device: draft.device,
      hf_cache: eng === "vieneu" ? draft.hf_cache : "",
    };
  }

  async function handleSaveSettings(event) {
    if (event && typeof event.preventDefault === "function") event.preventDefault();
    if (state.settingsBusy || !state.settingsData) return;
    const target = state.settingsFormTarget || {
      scope: state.settingsScope === "project" && state.settingsProjectId ? "project" : "global",
      projectId: state.settingsProjectId || null,
      runNumber: resolveSettingsProjectRunNumber(state.settingsData, state.settingsProjectId),
    };
    const scope = target.scope === "project" && target.projectId ? "project" : "global";
    const targetProjectId = scope === "project" ? target.projectId : state.settingsProjectId;
    const settingsRunNumber = scope === "project"
      ? (
        normalizePositiveRunNumber(target.runNumber) ??
        resolveSettingsProjectRunNumber(state.settingsData, targetProjectId)
      )
      : null;
    if (
      scope === "project" &&
      state.settingsData &&
      state.settingsData.project &&
      state.settingsData.project.id === targetProjectId
    ) {
      const liveRun = normalizePositiveRunNumber(state.settingsData.project.active_run_number);
      if (liveRun !== null && settingsRunNumber !== null && liveRun !== settingsRunNumber) {
        core.setFooterStatus("", "error", {
          i18nKey: "Cài đặt dự án đã chuyển phiên bản. Hãy bấm Làm mới trước khi lưu.",
        });
        return;
      }
    }
    const payload = {
      scope,
      project_id: targetProjectId,
      also_save_global: scope === "project" && Boolean(els.settingsAlsoGlobal.checked),
      ai: collectAiFormValues(),
      tts: {
        engine: state.settingsTtsEngine || els.settingsTtsEngine.value || "vieneu",
        profiles: serializeTtsProfiles(),
      },
    };
    if (settingsRunNumber !== null) {
      payload.expected_run_number = settingsRunNumber;
    }
    const saveSeq = ++state.settingsLoadSeq;
    setSettingsBusy(true);
    core.setFooterStatus("", "info", { i18nKey: "Đang lưu cài đặt…" });
    try {
      const updated = await actions.apiRequest("/api/settings", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(payload),
      });
      if (state.disposed) return;
      if (saveSeq === state.settingsLoadSeq && isSettingsPageVisible()) {
        hydrateSettingsPage(updated, {
          preferredTab: state.settingsTab,
          preserveScope: true,
          preserveDrafts: false,
          initialOpen: false,
          syncRoute: false,
        });
      }
      await actions.refreshStatus().catch(() => {});
      if (state.disposed) return;
      await actions.refreshProjects().catch(() => {});
      if (state.disposed) return;
      if (state.selectedProjectId) {
        await actions.loadProject(state.selectedProjectId, state.selectedVolumeId, { silent: true, background: true }).catch(() => {});
      }
      if (state.disposed) return;
      const savedKey = updated.consent_required_for_project
        ? "Đã lưu cài đặt. Địa chỉ AI mới sẽ yêu cầu xác nhận gửi dữ liệu trước khi chạy."
        : "Đã lưu cài đặt.";
      const savedMsg = core.t(savedKey);
      core.setFooterStatus(savedMsg, "success", { announce: false, i18nKey: savedKey });
      core.showToast(savedMsg, "success");
    } catch (err) {
      if (state.disposed) return;
      const field = err && err.details && err.details.field ? String(err.details.field) : "";
      if (field.startsWith("tts")) {
        setSettingsTab("tts", { syncRoute: true });
        patchSettingsTtsModel(ctx.settingsPresentation, (prev) => ({
          advancedOpen: true,
          advancedOpenSeq: prev.advancedOpenSeq + 1,
        }));
      } else if (field) {
        setSettingsTab("ai", { syncRoute: true });
      }
      if (err && err.message) {
        core.setFooterStatus(err.message, "error");
      } else {
        core.setFooterStatus("", "error", { i18nKey: "Không thể lưu cài đặt." });
      }
    } finally {
      if (!state.disposed) {
        setSettingsBusy(false);
      }
    }
  }

  async function handleDetectBundle() {
    if (state.settingsBusy) return;
    const folder = (els.settingsBundleFolder.value || "").trim();
    if (!folder) {
      core.setInlineFeedback(els.settingsDetectBundleResult, "", "warning", {
        i18nKey: "Nhập đường dẫn thư mục bộ giọng trước khi tự nhận diện.",
      });
      return;
    }
    setSettingsBusy(true);
    core.setInlineFeedback(els.settingsDetectBundleResult, "", "info", {
      i18nKey: "Đang quét thư mục bộ giọng…",
    });
    try {
      const result = await actions.apiRequest("/api/settings/detect-bundle", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ folder, preferred_engine: els.settingsTtsEngine.value || "vieneu" }),
      });
      if (state.disposed) return;
      if (result.found) {
        rememberCurrentTtsDraft();
        const eng = result.engine || "vieneu";
        const prev = state.settingsTtsDrafts[eng] || {};
        state.settingsTtsEngineDirty = true;
        state.settingsTtsDrafts[eng] = {
          dirty: new Set(["python", "model", "device", "hf_cache"]),
          python: result.python || prev.python || "",
          model: result.model || prev.model || "",
          device: result.device || "cpu",
          hf_cache: eng === "vieneu" ? (result.hf_cache || "") : "",
        };
        loadTtsEngineFields(eng);
        actions.renderSettingsTtsInstall();
        actions.maybeFetchTtsInstallForSettings(eng);
        actions.ensureVoiceCatalogLoaded(eng).catch(() => {});
        if (!result.complete) {
          patchSettingsTtsModel(ctx.settingsPresentation, (prev) => ({
            advancedOpen: true,
            advancedOpenSeq: prev.advancedOpenSeq + 1,
          }));
        }
        core.setInlineFeedback(els.settingsDetectBundleResult, result.message, result.complete ? "success" : "warning");
      } else {
        core.setInlineFeedback(els.settingsDetectBundleResult, result.message, "warning");
      }
    } catch (err) {
      if (state.disposed) return;
      if (err && err.message) {
        core.setInlineFeedback(els.settingsDetectBundleResult, err.message, "error");
      } else {
        core.setInlineFeedback(els.settingsDetectBundleResult, "", "error", {
          i18nKey: "Không nhận diện được thư mục bộ giọng.",
        });
      }
    } finally {
      if (!state.disposed) {
        setSettingsBusy(false);
      }
    }
  }

  async function handleProbeAi() {
    if (state.settingsBusy) return;
    const aiPayload = collectAiFormValues();
    aiPayload.project_id = state.settingsProjectId;
    setSettingsBusy(true);
    core.setInlineFeedback(els.settingsProbeAiResult, "", "info", {
      i18nKey: "Đang gửi yêu cầu kiểm tra ngắn tới máy chủ AI…",
    });
    try {
      const result = await actions.apiRequest("/api/settings/probe/ai", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(aiPayload),
      });
      if (state.disposed) return;
      core.setInlineFeedback(els.settingsProbeAiResult, result.message, "success");
      renderSettingsReadiness(result.readiness, result.usage, state.settingsData && state.settingsData.ffmpeg);
      await actions.refreshStatus().catch(() => {});
    } catch (err) {
      if (state.disposed) return;
      if (err && err.message) {
        core.setInlineFeedback(els.settingsProbeAiResult, err.message, "error");
      } else {
        core.setInlineFeedback(els.settingsProbeAiResult, "", "error", {
          i18nKey: "Kiểm tra kết nối AI thất bại.",
        });
      }
    } finally {
      if (!state.disposed) {
        setSettingsBusy(false);
      }
    }
  }

  async function handleProbeTts() {
    if (state.settingsBusy) return;
    const ttsPayload = collectActiveTtsFormValues();
    const eng = actions.normalizeTtsEngine(ttsPayload.engine) || actions.getSettingsDraftTtsEngine();
    const engineLabel = actions.getTtsEngineDisplayName(eng);
    setSettingsBusy(true);
    core.setInlineFeedback(els.settingsProbeTtsResult, "", "info", {
      i18nKey: "Đang kiểm tra danh mục và cấu hình {engine} (chỉ đọc)…",
      i18nParams: { engine: engineLabel },
    });
    try {
      const [catalogEntry, install] = await Promise.all([
        actions.ensureVoiceCatalogLoaded(eng, { force: true }),
        actions.maybeFetchTtsInstallForSettings(eng, { force: true }),
      ]);
      if (state.disposed) return;
      const entry = catalogEntry || actions.getVoiceCatalogEntry(eng);
      if (entry.status === "error") {
        core.setInlineFeedback(els.settingsProbeTtsResult, "", "error", {
          i18nKey: "Chưa kiểm tra được danh mục giọng đọc {engine}: {detail}",
          i18nParams: {
            engine: engineLabel,
            detail: entry.error || core.t("Kiểm tra bộ đọc thất bại."),
          },
        });
        return;
      }

      const voiceCount = Number.isInteger(entry.count) ? entry.count : entry.voices.length;
      const hasPaths = Boolean(
        ttsPayload.python &&
        ttsPayload.model &&
        (eng !== "vieneu" || ttsPayload.hf_cache),
      );
      const canPreview = eng === "omnivoice" || (install ? install.state === "ready" : hasPaths);

      if (voiceCount <= 0) {
        core.setInlineFeedback(els.settingsProbeTtsResult, "", "warning", {
          i18nKey: "Đã kiểm tra {engine}: chưa tìm thấy giọng đọc nào trong danh mục cục bộ.",
          i18nParams: { engine: engineLabel },
        });
      } else if (canPreview) {
        core.setInlineFeedback(els.settingsProbeTtsResult, "", "success", {
          i18nKey: "Đã kiểm tra {engine}: tìm thấy {count} giọng đọc cục bộ. Bấm «Nghe thử» để nghe trực tiếp.",
          i18nParams: { engine: engineLabel, count: voiceCount },
        });
      } else {
        core.setInlineFeedback(els.settingsProbeTtsResult, "", "warning", {
          i18nKey: "Tìm thấy {count} giọng đọc {engine}, nhưng cấu hình runtime/mô hình cục bộ chưa đầy đủ. Kiểm tra mục cài đặt mô hình hoặc đường dẫn Nâng cao.",
          i18nParams: { engine: engineLabel, count: voiceCount },
        });
      }
    } catch (err) {
      if (state.disposed) return;
      if (err && err.message) {
        core.setInlineFeedback(els.settingsProbeTtsResult, err.message, "error");
      } else {
        core.setInlineFeedback(els.settingsProbeTtsResult, "", "error", {
          i18nKey: "Kiểm tra bộ đọc thất bại.",
        });
      }
    } finally {
      if (!state.disposed) {
        setSettingsBusy(false);
      }
    }
  }

  async function handleProbeFfmpeg() {
    if (state.settingsBusy) return;
    setSettingsBusy(true);
    core.setInlineFeedback(els.settingsProbeFfmpegResult, "", "info", {
      i18nKey: "Đang kiểm tra FFmpeg và bộ mã hoá libmp3lame…",
    });
    try {
      const result = await actions.apiRequest("/api/settings/probe/ffmpeg", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ project_id: state.settingsProjectId }),
      });
      if (state.disposed) return;
      core.setInlineFeedback(els.settingsProbeFfmpegResult, result.message, result.ok ? "success" : "error");
      renderSettingsReadiness(result.readiness, result.usage, result.ffmpeg);
      await actions.refreshStatus().catch(() => {});
    } catch (err) {
      if (state.disposed) return;
      if (err && err.message) {
        core.setInlineFeedback(els.settingsProbeFfmpegResult, err.message, "error");
      } else {
        core.setInlineFeedback(els.settingsProbeFfmpegResult, "", "error", {
          i18nKey: "Kiểm tra FFmpeg thất bại.",
        });
      }
    } finally {
      if (!state.disposed) {
        setSettingsBusy(false);
      }
    }
  }

  return {
    isSettingsPageVisible,
    normalizeSettingsTab,
    parseAppHash,
    buildSettingsHash,
    buildStudioUrl,
    buildSettingsUrl,
    readHistoryState,
    writeHistoryState,
    canHistoryBackToStudio,
    syncSettingsTabInHistory,
    syncViewAccessibilityMeta,
    isElementVisiblyFocusable,
    captureStudioReturnSnapshot,
    restoreStudioReturnSnapshot,
    closeOpenDialogsForViewSwitch,
    enterSettingsPageView,
    leaveSettingsPageView,
    handleLocationRouteChange,
    setSettingsTab,
    setSettingsBusy,
    normalizePositiveRunNumber,
    resolveSettingsProjectRunNumber,
    makeProjectAiDraftKey,
    getActiveProjectDraftIdentity,
    getAiDraftBucket,
    clearInMemorySettingsSecrets,
    resetAllSettingsDrafts,
    markAiFieldDirty,
    markAiSecretDirty,
    getTtsDraftBucket,
    markTtsFieldDirty,
    resolveTtsEngineGuidance,
    rememberCurrentTtsDraft,
    loadTtsEngineFields,
    renderSettingsScopeHints,
    applySettingsScope,
    renderSettingsReadiness,
    hydrateSettingsPage,
    openSettingsPage,
    collectAiFormValues,
    serializeTtsProfiles,
    collectActiveTtsFormValues,
    handleSaveSettings,
    handleDetectBundle,
    handleProbeAi,
    handleProbeTts,
    handleProbeFfmpeg,
  };
}
