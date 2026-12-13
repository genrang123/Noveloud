import { PHASE_AUTO_STORAGE_KEY, createNavPageToken } from "./constants.js";

export function loadPhaseAutoPreference(win = typeof window !== "undefined" ? window : null) {
  try {
    const raw = win && win.localStorage ? win.localStorage.getItem(PHASE_AUTO_STORAGE_KEY) : null;
    if (raw === "0") return false;
    if (raw === "1") return true;
  } catch (_err) {
    // Ignore storage errors.
  }
  return true;
}

export function savePhaseAutoPreference(enabled, win = typeof window !== "undefined" ? window : null) {
  try {
    if (win && win.localStorage) {
      win.localStorage.setItem(PHASE_AUTO_STORAGE_KEY, enabled ? "1" : "0");
    }
  } catch (_err) {
    // Ignore storage errors.
  }
}

export function createInitialState(win = typeof window !== "undefined" ? window : null) {
  return {
    status: null,
    projects: [],
    selectedProjectId: null,
    pendingProjectId: null,
    selectedVolumeId: undefined,
    selectedChapterId: null,
    projectDetail: null,
    selectedPhaseId: "analyze",
    phaseAutoEnabled: loadPhaseAutoPreference(win),
    phaseScopeKey: "",
    phaseManualTabSelection: false,
    phaseProgressActiveKey: "",
    phaseProgressLastRatio: null,
    phaseProgressAwaitingDone: null,
    phaseProgressRuns: new Map(),
    phaseRerunRequestBusy: false,
    scopeTransitioning: false,
    voicesData: null,
    runsData: null,
    busyUpload: false,
    deleteBusy: false,
    renameBusy: false,
    chapterInclusionBusy: false,
    chapterInclusionReqSeq: 0,
    revealedChapterActionKey: "",
    contextMenuTarget: null,
    contextMenuOpenedAt: 0,
    pendingLongPressRelease: null,
    pendingRenameProject: null,
    pendingDeleteProject: null,
    projectRenameErrorSource: null,
    projectDeleteErrorSource: null,
    localeEpoch: 0,
    localeRefreshSeq: 0,
    primaryRequestBusy: false,
    folderOpenBusy: false,
    pendingAppendProjectId: null,
    pendingAppendRunNumber: null,
    pollTimer: null,
    pollSeq: 0,
    lastJobPhase: null,
    lastJobStatus: "",
    lastJobId: "",
    lastJobChangedCount: 0,
    lastJobProgressDone: 0,
    lastJobProgressTotal: 0,
    lastJobUpdatedAt: "",
    pendingPauses: new Map(),
    pauseFastPollWindow: null,
    loadRequestSeq: 0,
    voicesSeq: 0,
    pendingConsent: null,
    pendingUncertain: null,
    pendingRerunConfirm: null,
    pendingVoiceRole: null,
    voiceBusy: false,
    voiceActiveReqSeq: 0,
    voiceCloseTimer: null,
    voiceCloseSeq: 0,
    voiceClosing: false,
    ownedPrimaryRuns: new Map(),
    completedPrimaryRuns: new Set(),
    drawerOpener: null,
    lastStaleAudioRefreshKey: "",
    // Dedicated Settings page state & draft preservation
    settingsPageVisible: false,
    settingsLoadSeq: 0,
    settingsUserSelectedTab: false,
    settingsReturnSnapshot: null,
    settingsTab: "ai",
    settingsScope: "global",
    settingsProjectId: null,
    settingsProjectRunNumber: null,
    settingsFormTarget: { scope: "global", projectId: null, runNumber: null },
    settingsData: null,
    settingsAiDrafts: { global: null, projects: {} },
    settingsTtsEngine: "vieneu",
    settingsTtsEngineDirty: false,
    settingsTtsDrafts: {},
    settingsBusy: false,
    // Shared local TTS model installation controller state
    ttsInstallByEngine: {},
    ttsInstallSubmitting: {},
    ttsInstallSeq: {},
    ttsInstallPollTimers: {},
    ttsInstallPollErrors: {},
    ttsInstallMutationEpoch: 0,
    ttsInstallCompletedKeys: new Set(),
    ttsInstallJustCompleted: {},
    ttsInstallEndpointSupported: false,
    ttsInstallEndpointUnavailable: false,
    // Common lightweight settings voice catalog, preload & preview controller state
    settingsSavedTtsEngine: "",
    settingsVoiceCatalog: {},
    settingsVoiceCatalogInFlight: {},
    settingsVoiceSelectedByEngine: {},
    settingsVoicePreview: {
      reqSeq: 0,
      abort: null,
      engine: "",
      voiceId: "",
      voiceLabel: "",
      status: "idle",
      source: "",
      audioUrl: "",
      audioEl: null,
      error: null,
      mainAudioBound: false,
    },
    // Grouped OmniVoice detail cache, add/edit & delete dialog state
    omniVoiceDetails: {},
    omniVoiceDetailInFlight: {},
    omniAddVoiceBusy: false,
    omniAddVoiceMode: "create",
    omniAddVoiceLanguages: [],
    omniAddVoiceOrigin: null,
    omniAddVoiceEditTarget: null,
    omniAddVoiceError: null,
    omniDeleteVoiceBusy: false,
    omniDeleteVoiceTarget: null,
    omniDeleteVoiceError: null,
    // Multilingual edition & single-voice confirmation state
    editionBusy: false,
    editionReqSeq: 0,
    editionSourceEditorOpen: false,
    editionSourceScopeKey: "",
    singleVoiceBusy: false,
    pendingSingleVoice: null,
    // M4B export dialog state
    m4bExportBusy: false,
    m4bExportSeq: 0,
    pendingM4bExport: null,
    // New-book import preview & confirmation dialog state
    importPreviewBusy: false,
    importSubmitBusy: false,
    importPreviewSeq: 0,
    importSubmitSeq: 0,
    importPreviewAbort: null,
    importSubmitAbort: null,
    pendingImport: null,
    // Session lifecycle metadata
    navPageToken: createNavPageToken(),
    started: false,
    disposed: false,
  };
}

function buildSnapshot(state, els, version) {
  const settingsVisible = Boolean(
    state.settingsPageVisible ||
    (els && els.settingsPage && !els.settingsPage.hidden),
  );
  return Object.freeze({
    version,
    started: Boolean(state.started),
    disposed: Boolean(state.disposed),
    status: state.status,
    projects: state.projects,
    selectedProjectId: state.selectedProjectId,
    pendingProjectId: state.pendingProjectId,
    selectedVolumeId: state.selectedVolumeId,
    selectedChapterId: state.selectedChapterId,
    projectDetail: state.projectDetail,
    selectedPhaseId: state.selectedPhaseId,
    phaseAutoEnabled: Boolean(state.phaseAutoEnabled),
    phaseScopeKey: state.phaseScopeKey,
    scopeTransitioning: Boolean(state.scopeTransitioning),
    voicesData: state.voicesData,
    runsData: state.runsData,
    busyUpload: Boolean(state.busyUpload),
    deleteBusy: Boolean(state.deleteBusy),
    renameBusy: Boolean(state.renameBusy),
    chapterInclusionBusy: Boolean(state.chapterInclusionBusy),
    primaryRequestBusy: Boolean(state.primaryRequestBusy),
    editionBusy: Boolean(state.editionBusy),
    editionSourceEditorOpen: Boolean(state.editionSourceEditorOpen),
    localeEpoch: state.localeEpoch,
    settingsVisible,
    settingsTab: state.settingsTab,
    settingsScope: state.settingsScope,
    settingsBusy: Boolean(state.settingsBusy),
    settingsTtsEngine: state.settingsTtsEngine,
    settingsData: state.settingsData,
    ttsInstallByEngine: state.ttsInstallByEngine,
    settingsVoicePreviewStatus: state.settingsVoicePreview ? state.settingsVoicePreview.status : "idle",
    contextMenuTarget: state.contextMenuTarget,
    pendingConsent: state.pendingConsent,
    pendingUncertain: state.pendingUncertain,
    pendingRerunConfirm: state.pendingRerunConfirm,
    pendingVoiceRole: state.pendingVoiceRole,
    pendingSingleVoice: state.pendingSingleVoice,
    m4bExportBusy: Boolean(state.m4bExportBusy),
    pendingM4bExport: state.pendingM4bExport,
    importPreviewBusy: Boolean(state.importPreviewBusy),
    importSubmitBusy: Boolean(state.importSubmitBusy),
    pendingImport: state.pendingImport,
    pendingRenameProject: state.pendingRenameProject,
    pendingDeleteProject: state.pendingDeleteProject,
    omniAddVoiceBusy: Boolean(state.omniAddVoiceBusy),
    omniAddVoiceMode: state.omniAddVoiceMode,
    omniDeleteVoiceBusy: Boolean(state.omniDeleteVoiceBusy),
  });
}

export function createSessionStore(state, els) {
  const listeners = new Set();
  let version = 0;
  let cachedSnapshot = buildSnapshot(state, els, version);

  function subscribe(listener) {
    if (typeof listener !== "function") {
      return () => {};
    }
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  }

  function getSnapshot() {
    return cachedSnapshot;
  }

  function snapshotDiffers(a, b) {
    for (const key of Object.keys(b)) {
      if (key === "version") continue;
      if (!Object.is(a[key], b[key])) return true;
    }
    return false;
  }

  function notify() {
    if (state.disposed) return cachedSnapshot;
    version += 1;
    cachedSnapshot = buildSnapshot(state, els, version);
    for (const listener of [...listeners]) {
      try {
        listener();
      } catch (_err) {
        // Isolate subscriber errors so session state updates continue reliably.
      }
    }
    return cachedSnapshot;
  }

  function notifyIfChanged() {
    if (state.disposed) return cachedSnapshot;
    const candidate = buildSnapshot(state, els, version + 1);
    if (!snapshotDiffers(cachedSnapshot, candidate)) {
      return cachedSnapshot;
    }
    version += 1;
    cachedSnapshot = candidate;
    for (const listener of [...listeners]) {
      try {
        listener();
      } catch (_err) {
        // Isolate subscriber errors so session state updates continue reliably.
      }
    }
    return cachedSnapshot;
  }

  function clearListeners() {
    listeners.clear();
  }

  return {
    subscribe,
    getSnapshot,
    notify,
    notifyIfChanged,
    clearListeners,
  };
}
