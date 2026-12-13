import {
  DEFAULT_COST_NOTICE,
  DEFAULT_DATA_NOTICE,
  OMNI_MAX_NEUTRAL_SAMPLES,
  OMNI_OPTIONAL_EMOTIONS,
  PHASE_ORDER,
  SETTINGS_VALID_TABS,
  SOURCE_PRESET_CODES,
  SUPERTONIC_OPENRAIL_LICENSE_URL,
  TTS_CPU_ONLY_ENGINES,
  TTS_ENGINE_LABELS,
  TTS_INSTALL_ENGINES,
  isCpuOnlyTtsEngine,
} from "./constants.js";
import { collectStudioElements, refreshStudioElements } from "./elements.js";
import { createInitialState, createSessionStore } from "./state.js";
import { createCoreModule } from "./core.js";
import { createNetworkModule } from "./network.js";
import { createEditionsModule } from "./editions.js";
import { createDrawersModule } from "./drawers.js";
import { createProjectsModule } from "./projects.js";
import { createPhasesModule } from "./phases.js";
import { createOutputModule } from "./output.js";
import { createM4bExportModule } from "./m4bExport.js";
import { createProjectImportModule } from "./projectImport.js";
import { createWorkspaceLoaderModule } from "./workspaceLoader.js";
import { createRunsModule } from "./runs.js";
import { createTtsInstallModule } from "../settings/ttsInstall.js";
import { createVoiceDialogsModule } from "../voices/voiceDialogs.js";
import { createVoiceCatalogModule } from "../voices/voiceCatalog.js";
import { createOmniVoicesModule } from "../voices/omniVoices.js";
import { createSettingsModule } from "../settings/settings.js";
import { createLocaleRefreshModule } from "./localeRefresh.js";
import { createSettingsPresentationModel } from "../settings/presentation/model.js";
import { createWorkspacePresentationStore } from "./presentation/index.js";

function createSessionLifecycle(getWin) {
  const timers = new Set();
  const abortControllers = new Set();
  const cleanups = new Set();

  function setTimeoutTracked(fn, delayMs) {
    const win = getWin();
    const setTimer = win && typeof win.setTimeout === "function"
      ? win.setTimeout.bind(win)
      : setTimeout;
    const id = setTimer(() => {
      timers.delete(id);
      fn();
    }, delayMs);
    timers.add(id);
    return id;
  }

  function clearTimeoutTracked(id) {
    if (id === null || id === undefined) return;
    timers.delete(id);
    const win = getWin();
    const clearTimer = win && typeof win.clearTimeout === "function"
      ? win.clearTimeout.bind(win)
      : clearTimeout;
    clearTimer(id);
  }

  function trackAbortController(controller) {
    if (!controller) return () => {};
    abortControllers.add(controller);
    return () => {
      abortControllers.delete(controller);
    };
  }

  function registerCleanup(fn) {
    if (typeof fn !== "function") return () => {};
    cleanups.add(fn);
    return () => {
      cleanups.delete(fn);
    };
  }

  function disposeAll() {
    for (const id of [...timers]) {
      clearTimeoutTracked(id);
    }
    timers.clear();

    for (const ctrl of [...abortControllers]) {
      try {
        ctrl.abort();
      } catch (_err) {
        // Ignore abort errors during teardown.
      }
    }
    abortControllers.clear();

    for (const cleanup of [...cleanups]) {
      try {
        cleanup();
      } catch (_err) {
        // Isolate cleanup failures so all session resources are released.
      }
    }
    cleanups.clear();
  }

  return {
    setTimeout: setTimeoutTracked,
    clearTimeout: clearTimeoutTracked,
    trackAbortController,
    registerCleanup,
    disposeAll,
  };
}

/**
 * Create an isolated, React-owned Studio session bound to explicit `services`.
 *
 * Each mounted Studio app owns its own `state`, `els`, `actions`, timers,
 * polling, in-flight request AbortControllers, media guards, and listeners.
 * Zero module-level mutable singletons and zero side effects on import.
 */
export function createStudioSession(services = {}) {
  const getWin = () => {
    if (services && services.window) return services.window;
    return typeof window !== "undefined" ? window : null;
  };
  const getDoc = () => {
    if (services && services.document) return services.document;
    return typeof document !== "undefined" ? document : null;
  };

  const state = createInitialState(getWin());
  const els = collectStudioElements(getDoc());
  const dialogOpeners = new WeakMap();
  const store = createSessionStore(state, els);
  const portalStore = (services && services.presentation && services.presentation.store) || null;
  const settingsPresentation = createSettingsPresentationModel({
    portalStore,
  });
  const workspacePresentation = createWorkspacePresentationStore({
    portalStore,
  });
  workspacePresentation.setSlice(
    "output",
    (prev) => ({ ...prev, phaseAutoChecked: Boolean(state.phaseAutoEnabled) }),
    { sync: false },
  );
  const lifecycle = createSessionLifecycle(getWin);
  const actions = {};
  const labels = {};

  const ctx = {
    services,
    state,
    els,
    actions,
    labels,
    dialogOpeners,
    settingsPresentation,
    workspacePresentation,
    lifecycle,
    notify: store.notify,
    notifyIfChanged: store.notifyIfChanged,
    core: null,
  };

  const core = createCoreModule(ctx);
  ctx.core = core;

  const network = createNetworkModule(ctx);
  const editions = createEditionsModule(ctx);
  const drawers = createDrawersModule(ctx);
  const projects = createProjectsModule(ctx);
  const phases = createPhasesModule(ctx);
  const output = createOutputModule(ctx);
  const m4bExport = createM4bExportModule(ctx);
  const projectImport = createProjectImportModule(ctx);
  const workspaceLoader = createWorkspaceLoaderModule(ctx);
  const runs = createRunsModule(ctx);
  const ttsInstall = createTtsInstallModule(ctx);
  const voiceDialogs = createVoiceDialogsModule(ctx);
  const voiceCatalog = createVoiceCatalogModule(ctx);
  const omniVoices = createOmniVoicesModule(ctx);
  const settings = createSettingsModule(ctx);
  const localeRefresh = createLocaleRefreshModule(ctx);

  function refreshElements(doc = getDoc()) {
    return refreshStudioElements(els, doc);
  }

  function getTtsInstallState() {
    return Object.assign({}, state.ttsInstallByEngine);
  }

  function refreshLocale(...args) {
    return localeRefresh.handleLocaleChange(...args);
  }

  function getPublicStudioApi() {
    return {
      isPhaseAutoEnabled: core.isPhaseAutoEnabled,
      startStudioRun: runs.startStudioRun,
      syncPhaseWorkspaces: (...args) => phases.syncPhaseWorkspaces(...args),
      getTtsInstallState,
      refreshLocale,
    };
  }

  Object.assign(
    actions,
    core,
    network,
    editions,
    drawers,
    projects,
    phases,
    output,
    m4bExport,
    projectImport,
    workspaceLoader,
    runs,
    ttsInstall,
    voiceDialogs,
    voiceCatalog,
    omniVoices,
    settings,
    localeRefresh,
    {
      // Shared constants & maps referenced by event bindings and feature modules
      PHASE_ORDER,
      PHASE_SHORT_LABELS: labels.PHASE_SHORT_LABELS,
      PHASE_PANEL_LABELS: labels.PHASE_PANEL_LABELS,
      PHASE_STATUS_LABELS: labels.PHASE_STATUS_LABELS,
      PHASE_PROGRESS_LABELS: labels.PHASE_PROGRESS_LABELS,
      DEFAULT_DATA_NOTICE,
      DEFAULT_COST_NOTICE,
      TTS_INSTALL_ENGINES,
      TTS_CPU_ONLY_ENGINES,
      TTS_ENGINE_LABELS,
      SUPERTONIC_OPENRAIL_LICENSE_URL,
      SOURCE_PRESET_CODES,
      SETTINGS_VALID_TABS,
      OMNI_VOICE_EMOTIONS: labels.OMNI_VOICE_EMOTIONS,
      OMNI_OPTIONAL_EMOTIONS,
      OMNI_MAX_NEUTRAL_SAMPLES,
      isCpuOnlyTtsEngine,
      dialogOpeners,
      refreshElements,
      getTtsInstallState,
      refreshLocale,
      getPublicStudioApi,
      getWorkspacePresentation: () => workspacePresentation,
    },
  );

  let startPromise = null;

  async function start() {
    if (state.disposed) return;
    if (state.started) {
      return startPromise || undefined;
    }
    state.started = true;
    refreshElements(getDoc());
    store.notify();

    const win = getWin();
    if (win && typeof win.addEventListener === "function") {
      const onLocaleChange = (event) => localeRefresh.handleLocaleChange(event);
      win.addEventListener("studio:localechange", onLocaleChange);
      lifecycle.registerCleanup(() => {
        if (typeof win.removeEventListener === "function") {
          win.removeEventListener("studio:localechange", onLocaleChange);
        }
      });
    }

    const reader = core.readerApi();
    if (reader && typeof reader.init === "function") {
      reader.init({
        apiRequest: network.apiRequest,
        onPlaySpan: (spanId) => {
          const player = core.playerApi();
          if (!player) return;
          const curTrack = player.getState().track;
          if (curTrack && curTrack.kind === "merged" && state.projectDetail) {
            const activeCh = projects.getSelectedChapter(state.projectDetail);
            if (activeCh && activeCh.audio_ready && activeCh.audio_url && !activeCh.audio_stale) {
              output.syncPlayerForChapter(state.projectDetail, activeCh, { autoplay: true, preferChapter: true });
              return;
            }
          }
          player.playSpan(spanId);
        },
        onRunContinue: () => runs.handlePrimaryAction(),
        onRepairSpeakers: (projectId, chapterId) => runs.runSpeakerRepair(projectId, chapterId),
        onOpenCreate: () => {
          const doc = core.getDoc();
          const active = doc && doc.activeElement;
          const emptyBox = doc && typeof doc.getElementById === "function" ? doc.getElementById("reader-empty") : null;
          const opener = (active && emptyBox && typeof emptyBox.contains === "function" && emptyBox.contains(active))
            ? active
            : els.createProjectBtn;
          core.openModalWithReturnFocus(els.createDialog, { opener });
        },
        onSentenceMutated: editions.handleSentenceMutated,
        showToast: core.showToast,
      });
    }

    const player = core.playerApi();
    if (player && typeof player.init === "function") {
      player.init({
        apiRequest: network.apiRequest,
        onActiveCue: (cue, opts) => {
          const r = core.readerApi();
          if (r) r.setActiveCue(cue, opts);
        },
        onTimelineLoaded: (meta) => {
          if (!meta || meta.kind !== "chapter" || meta.chapterId === null || meta.chapterId === undefined) {
            return;
          }
          const r = core.readerApi();
          if (r) r.setTimelineMeta(meta);
        },
        onError: (msg) => core.showToast(msg, "error"),
        onStaleTrack: (track) => {
          output.handleStaleOrBrokenAudioTrack(track, { isAudioError: false });
        },
        onAudioError: (track) => {
          output.handleStaleOrBrokenAudioTrack(track, { isAudioError: true });
        },
      });
    }

    const initialHash = win && win.location ? win.location.hash : "";
    const initialRoute = settings.parseAppHash(initialHash);
    const bootedOnSettings = initialRoute.view === "settings" && !initialRoute.isAnchor;
    if (bootedOnSettings) {
      settings.enterSettingsPageView({
        preferredTab: initialRoute.subtarget || initialRoute.tab,
        syncHistory: "replace",
        focusPage: true,
      });
    } else {
      if (!initialRoute.isAnchor) {
        settings.writeHistoryState(
          "replaceState",
          { studioRoute: "studio", pageToken: state.navPageToken },
          settings.buildStudioUrl(),
          "",
        );
      }
      settings.syncViewAccessibilityMeta();
    }

    startPromise = (async () => {
      try {
        await Promise.all([workspaceLoader.refreshStatus(), workspaceLoader.refreshProjects()]);
        if (state.disposed) return;

        voiceCatalog.preloadSavedEngineVoiceCatalog().catch(() => {});

        let lastId = null;
        try {
          if (win && win.localStorage) {
            lastId = win.localStorage.getItem("story_audiobook_last_project");
          }
        } catch (_err) {
          lastId = null;
        }
        let initialProjectId = null;
        if (lastId && state.projects.some((p) => p.id === lastId)) {
          initialProjectId = lastId;
        } else if (state.projects.length > 0) {
          initialProjectId = state.projects[0].id;
        }

        if (initialProjectId) {
          state.selectedProjectId = initialProjectId;
          store.notify();
        } else {
          workspaceLoader.renderEmptyWorkspace();
        }

        const bootTasks = [];
        if (initialProjectId) {
          bootTasks.push(projects.openProjectWithRememberedVolume(initialProjectId, { silent: true }));
        }
        if (bootedOnSettings && settings.isSettingsPageVisible()) {
          const bootTab = state.settingsUserSelectedTab
            ? state.settingsTab
            : (initialRoute.subtarget || initialRoute.tab);
          bootTasks.push(
            settings.openSettingsPage(bootTab, {
              isRefresh: false,
              syncHistory: "none",
              focusPage: false,
            }),
          );
        }
        if (bootTasks.length > 0) {
          await Promise.all(bootTasks);
        }
        if (state.disposed) return;

        workspaceLoader.schedulePolling();
        for (const rememberedEngine of ttsInstall.loadRememberedInstallingEngines()) {
          if (!state.ttsInstallPollTimers[rememberedEngine]) {
            ttsInstall.fetchTtsInstallStatus(rememberedEngine, { fromPoll: true }).catch(() => {});
          }
        }
      } catch (err) {
        if (!state.disposed) {
          core.showToast((err && err.message) || core.t("Không thể kết nối máy chủ web cục bộ."), "error");
        }
      }
    })();

    return startPromise;
  }

  function dispose() {
    if (state.disposed) return;
    state.disposed = true;

    // Bump all async epochs so any in-flight responses self-invalidate immediately.
    state.loadRequestSeq += 1;
    state.pollSeq += 1;
    state.voicesSeq += 1;
    state.localeEpoch += 1;
    state.localeRefreshSeq += 1;
    state.settingsLoadSeq += 1;
    state.editionReqSeq += 1;
    state.chapterInclusionReqSeq += 1;
    state.m4bExportSeq += 1;
    state.m4bExportBusy = false;
    state.pendingM4bExport = null;
    state.importPreviewSeq += 1;
    state.importSubmitSeq += 1;
    if (state.importPreviewAbort) {
      try {
        state.importPreviewAbort.abort();
      } catch (_err) {
        // Ignore abort errors on teardown.
      }
      state.importPreviewAbort = null;
    }
    if (state.importSubmitAbort) {
      try {
        state.importSubmitAbort.abort();
      } catch (_err) {
        // Ignore abort errors on teardown.
      }
      state.importSubmitAbort = null;
    }
    state.importPreviewBusy = false;
    state.importSubmitBusy = false;
    state.pendingImport = null;
    state.ttsInstallMutationEpoch += 1;
    for (const eng of TTS_INSTALL_ENGINES) {
      state.ttsInstallSeq[eng] = (Number(state.ttsInstallSeq[eng]) || 0) + 1;
    }

    workspaceLoader.stopPolling();
    ttsInstall.stopAllTtsInstallPolls();
    voiceDialogs.cancelPendingVoiceDialogClose();
    voiceCatalog.stopSettingsVoicePreview({ clearError: true });
    settings.clearInMemorySettingsSecrets();
    projects.closeProjectContextMenu({ restoreFocus: false });
    drawers.closeDrawers({ restoreFocus: false });

    const translationMod = core.translationApi();
    if (translationMod && typeof translationMod.stopPreview === "function") {
      try {
        translationMod.stopPreview();
      } catch (_err) {
        // Ignore teardown errors.
      }
    }
    const voicesMod = core.voicesApi();
    if (voicesMod && typeof voicesMod.stop === "function") {
      try {
        voicesMod.stop();
      } catch (_err) {
        // Ignore teardown errors.
      }
    }

    lifecycle.disposeAll();
    settingsPresentation.dispose();
    workspacePresentation.dispose();
    store.clearListeners();
  }

  return {
    state,
    els,
    actions,
    services,
    dialogOpeners,
    settingsPresentation,
    workspacePresentation,
    start,
    dispose,
    subscribe: store.subscribe,
    getSnapshot: store.getSnapshot,
  };
}
