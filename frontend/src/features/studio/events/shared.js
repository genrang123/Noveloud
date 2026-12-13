import { OMNI_OPTIONAL_EMOTIONS, PHASE_ORDER } from "../constants.js";

/**
 * Explicit machine-readable contract of session action, state, element, and
 * service names consumed by the React Studio event layer (`frontend/src/features/studio/events/*`).
 *
 * Integration modules (such as `createStudioSession`) can assert against this
 * list to guarantee full event parity without relying on undeclared globals.
 */
export const REQUIRED_SESSION_ACTIONS = Object.freeze([
  // Core, modal, focus, toast & network helpers
  "t",
  "safeFocus",
  "setButtonDisabled",
  "showToast",
  "setInlineFeedback",
  "openModalWithReturnFocus",
  "closeModalAndRestoreFocus",
  "restoreModalOpenerFocus",
  "savePhaseAutoPreference",
  "apiRequest",

  // Uploads, projects, volumes, runs & context menu
  "uploadStoryFile",
  "startBookImportPreview",
  "handleImportPreviewRetry",
  "handleImportChooseAnotherFile",
  "handleImportSourceLanguageChange",
  "handleImportSourceCustomInput",
  "handleImportAudioLanguageChange",
  "handleProjectImportSubmit",
  "handleProjectImportDialogCancel",
  "closeProjectImportDialog",
  "triggerAppendVolumePicker",
  "parsePositiveVolumeId",
  "renderVolumeAndChapters",
  "loadProject",
  "loadRememberedVolume",
  "setPhaseControlsInert",
  "bindProjectContextTriggers",
  "resolveProjectContextTarget",
  "handleChapterInclusionButtonClick",
  "closeProjectContextMenu",
  "openProjectRenameDialog",
  "openProjectDeleteDialog",
  "handleProjectRenameSubmit",
  "handleProjectDeleteSubmit",
  "isSuppressedLongPressEvent",

  // Workspace phases, output actions, editions, consent & uncertain dialogs
  "clearPhaseStripAndPanels",
  "renderSelectedPhasePanel",
  "renderOutputPane",
  "handlePhaseProgressDone",
  "handlePrimaryAction",
  "handleOpenAudioFolder",
  "playMergedAudio",
  "playPreviousExportAudio",
  "handleGuardedAudioDownloadClick",
  "openM4bExportDialog",
  "handleM4bExportDialogCancel",
  "handleM4bTitleInput",
  "handleM4bCoverChange",
  "handleM4bCoverClear",
  "handleM4bExportSubmit",
  "getDetailEdition",
  "getEditionLanguage",
  "getEditionLanguageLabel",
  "patchProjectEdition",
  "selectAudioVersion",
  "toggleEditionAddLanguage",
  "closeEditionAddLanguage",
  "handleEditionAddLanguageChange",
  "handleEditionAddLanguageSubmit",
  "handleEditionEngineChange",
  "renderEditionBar",
  "syncEditionSourceControlsState",
  "resolveSelectedSourceLanguageCode",
  "getSourceLanguageLabel",
  "handleSingleVoiceConfirmSubmit",
  "closeSingleVoiceDialog",
  "isViewingScope",
  "startStudioRun",
  "handleRerunAllClick",
  "openRerunConfirmDialog",
  "closeRerunConfirmDialog",
  "handleRerunConfirmClick",
  "renderRerunConfirmDialogContent",

  // Voice assignment & OmniVoice CRUD / batch bridge
  "handleRefreshVoiceCatalog",
  "openOmniAddVoiceDialog",
  "getVoiceCatalogEntry",
  "upsertVoiceInCatalog",
  "ensureVoiceCatalogLoaded",
  "invalidateOmniVoiceDetail",
  "refreshActiveOmniProjectAfterMutation",
  "renderSettingsVoiceLibrary",
  "renderSidebarOmniAddVoice",
  "syncVoiceDialogOmniRow",
  "isOmniEditMode",
  "isOmniBatchBusy",
  "closeOmniAddVoiceDialog",
  "openOmniEditVoiceDialog",
  "openOmniDeleteVoiceDialog",
  "toggleOmniAddVoiceLanguage",
  "handleOmniAddVoiceSubmit",
  "getOmniInputFiles",
  "updateOmniFileStatus",
  "updateOmniPrimaryNeutralControls",
  "renderOmniAddVoiceError",
  "clearOmniFileInput",
  "handleOmniDeleteVoiceSubmit",
  "closeOmniDeleteVoiceDialog",
  "handleSaveVoiceDialog",
  "cancelPendingVoiceDialogClose",

  // Drawers, focus trapping, chapter inclusion & routing
  "closeDrawers",
  "toggleLibraryDrawer",
  "toggleOutputDrawer",
  "isSettingsPageVisible",
  "getActiveDrawer",
  "hasTopLayerOverlayOverDrawer",
  "getDrawerTabbables",
  "focusFirstInDrawer",
  "getSelectedChapter",
  "syncChapterInclusionBars",
  "handleLocationRouteChange",

  // Settings page, AI/TTS drafts, voice library preview & probes
  "openSettingsPage",
  "leaveSettingsPageView",
  "handleSaveSettings",
  "normalizeSettingsTab",
  "stopSettingsVoicePreview",
  "syncSettingsTabInHistory",
  "renderSettingsTtsInstall",
  "maybeFetchTtsInstallForSettings",
  "getSettingsDraftTtsEngine",
  "markAiFieldDirty",
  "markAiSecretDirty",
  "applySettingsScope",
  "markTtsFieldDirty",
  "rememberCurrentTtsDraft",
  "loadTtsEngineFields",
  "handleSettingsVoicePreviewClick",
  "getSelectedSettingsVoiceId",
  "selectSettingsVoice",
  "handleDetectBundle",
  "handleProbeAi",
  "handleProbeTts",
  "handleProbeFfmpeg",
  "stopAllTtsInstallPolls",
]);

export const OPTIONAL_SESSION_ACTIONS = Object.freeze([
  "getDoc",
  "getWin",
  "batchApi",
  "dialogOpeners",
  "setPhaseAutoEnabled",
]);

export const OMNI_EMOTION_KEYS = Object.freeze(["neutral", ...OMNI_OPTIONAL_EMOTIONS]);
export { OMNI_OPTIONAL_EMOTIONS, PHASE_ORDER };

export function getSessionActions(session) {
  return (session && session.actions) || {};
}

export function getSessionState(session) {
  return (session && session.state) || null;
}

export function getSessionEls(session) {
  return (session && session.els) || {};
}

export function getSessionDoc(session) {
  const actions = getSessionActions(session);
  if (typeof actions.getDoc === "function") {
    const doc = actions.getDoc();
    if (doc) return doc;
  }
  if (session && session.services && session.services.document) {
    return session.services.document;
  }
  return typeof document !== "undefined" ? document : null;
}

export function getSessionWin(session) {
  const actions = getSessionActions(session);
  if (typeof actions.getWin === "function") {
    const win = actions.getWin();
    if (win) return win;
  }
  if (session && session.services && session.services.window) {
    return session.services.window;
  }
  return typeof window !== "undefined" ? window : null;
}

export function getDialogOpeners(session) {
  if (session && session.dialogOpeners && typeof session.dialogOpeners.get === "function") {
    return session.dialogOpeners;
  }
  const actions = getSessionActions(session);
  if (actions.dialogOpeners && typeof actions.dialogOpeners.get === "function") {
    return actions.dialogOpeners;
  }
  return null;
}

export function getBatchController(session) {
  const actions = getSessionActions(session);
  if (typeof actions.batchApi === "function") {
    const api = actions.batchApi();
    if (api) return api;
  }
  return session?.services?.batch ?? null;
}

export function resolveEl(session, elKey, fallbackId, event) {
  const els = getSessionEls(session);
  if (els && els[elKey]) return els[elKey];
  if (event && event.currentTarget) return event.currentTarget;
  if (fallbackId) {
    const doc = getSessionDoc(session);
    if (doc && typeof doc.getElementById === "function") {
      return doc.getElementById(fallbackId);
    }
  }
  return null;
}

export function callAction(session, name, ...args) {
  const actions = getSessionActions(session);
  const fn = actions[name];
  if (typeof fn === "function") {
    return fn(...args);
  }
  return undefined;
}

export function translate(session, source, params) {
  const actions = getSessionActions(session);
  if (typeof actions.t === "function") {
    return actions.t(source, params);
  }
  const text = String(source ?? "");
  if (!params || typeof params !== "object") return text;
  return text.replace(/\{([a-zA-Z0-9_]+)\}/g, (match, key) => {
    if (Object.prototype.hasOwnProperty.call(params, key)) {
      const val = params[key];
      if (val !== undefined && val !== null) return String(val);
    }
    return match;
  });
}

export function getNativeEvent(event) {
  if (!event) return null;
  return event.nativeEvent || event;
}

export function getEventDetail(event) {
  if (!event) return null;
  if (event.nativeEvent && event.nativeEvent.detail !== undefined && event.nativeEvent.detail !== null) {
    return event.nativeEvent.detail;
  }
  if (event.detail !== undefined && event.detail !== null && typeof event.detail === "object") {
    return event.detail;
  }
  return null;
}

export function isComposingEvent(event) {
  if (!event) return false;
  return Boolean(event.isComposing || (event.nativeEvent && event.nativeEvent.isComposing));
}

export function scheduleMicrotask(fn) {
  if (typeof queueMicrotask === "function") {
    queueMicrotask(fn);
  } else {
    Promise.resolve().then(fn);
  }
}

/**
 * Compose multiple React 19 callback refs (each optionally returning a cleanup
 * function) into a single ref callback with full cleanup chaining.
 */
export function composeRefCallbacks(...refs) {
  const activeRefs = refs.filter((r) => typeof r === "function");
  if (activeRefs.length === 0) return undefined;
  if (activeRefs.length === 1) return activeRefs[0];
  return (node) => {
    const cleanups = [];
    for (const refFn of activeRefs) {
      const cleanup = refFn(node);
      if (typeof cleanup === "function") {
        cleanups.push(cleanup);
      }
    }
    if (cleanups.length === 0) return undefined;
    return () => {
      for (const cleanup of cleanups) {
        cleanup();
      }
    };
  };
}

/**
 * Create a focused React 19 ref callback that installs native DOM listeners
 * ONLY for:
 *  - custom/non-React events (`always: true`, e.g. `sakuga:done`), OR
 *  - non-bubbling programmatic dispatches (`!nativeEvent.bubbles`) that cannot
 *    reach React's root delegation container, OR
 *  - explicit `shouldHandle(nativeEvent)` predicates.
 *
 * Returns a React 19 ref cleanup function that removes every installed listener.
 */
export function createNativeInteropRef(specs) {
  if (!Array.isArray(specs) || specs.length === 0) return undefined;
  return (node) => {
    if (!node || typeof node.addEventListener !== "function") return undefined;
    const cleanups = [];
    for (const spec of specs) {
      if (!spec || !spec.type || typeof spec.handler !== "function") continue;
      const listener = (nativeEvent) => {
        if (typeof spec.shouldHandle === "function") {
          if (!spec.shouldHandle(nativeEvent)) return;
        } else if (!spec.always && nativeEvent && nativeEvent.bubbles) {
          return;
        }
        spec.handler(nativeEvent);
      };
      node.addEventListener(spec.type, listener, spec.options);
      cleanups.push(() => {
        if (typeof node.removeEventListener === "function") {
          node.removeEventListener(spec.type, listener, spec.options);
        }
      });
    }
    return () => {
      for (const cleanup of cleanups) {
        cleanup();
      }
    };
  };
}

/**
 * Bind a native `<input type="radio">` or `<input type="checkbox">` so that:
 *  - React's `onChange` handles standard pointer/Space clicks via React's
 *    ChangeEventPlugin without double-firing on the subsequent native `change`.
 *  - Programmatic `dispatchEvent(new Event("change", { bubbles: true|false }))`
 *    and radio arrow-key native `change` events (which React's ChangeEventPlugin
 *    ignores because it only watches `click` for radio/checkbox) ALSO fire
 *    exactly once.
 */
export function createCheckableInputEventProps(handler) {
  let skipNextNativeChange = false;

  const onChange = (event) => {
    skipNextNativeChange = true;
    scheduleMicrotask(() => {
      skipNextNativeChange = false;
    });
    handler(event);
  };

  const ref = createNativeInteropRef([
    {
      type: "change",
      shouldHandle: () => {
        if (skipNextNativeChange) {
          skipNextNativeChange = false;
          return false;
        }
        return true;
      },
      handler,
    },
  ]);

  return { onChange, ref };
}

export const EMPTY_PROPS = Object.freeze({});
