import { runSyncCommit } from "../../../shared/react/syncCommit.js";
import {
  CANONICAL_EDITION_LANGUAGES,
  EDITION_LANGUAGE_KEYS,
} from "../../../i18n/languages.js";

export { PHASE_ORDER } from "../constants.js";

export const DEFAULT_EDITION_LANGUAGE_OPTIONS = Object.freeze(
  CANONICAL_EDITION_LANGUAGES.map((code) =>
    Object.freeze({
      value: code,
      label: EDITION_LANGUAGE_KEYS[code] || code,
      isStaticDefault: true,
    }),
  ),
);

export const DEFAULT_PHASE_TABS = Object.freeze([
  Object.freeze({
    value: "analyze",
    label: "Phân tích",
    visualStatus: "pending",
    badge: "",
    ariaLabel: "",
    title: "",
  }),
  Object.freeze({
    value: "translate",
    label: "Dịch",
    visualStatus: "pending",
    badge: "",
    ariaLabel: "",
    title: "",
  }),
  Object.freeze({
    value: "assign_voices",
    label: "Gán giọng",
    visualStatus: "pending",
    badge: "",
    ariaLabel: "",
    title: "",
  }),
  Object.freeze({
    value: "synthesize_audio",
    label: "Tạo audio",
    visualStatus: "pending",
    badge: "",
    ariaLabel: "",
    title: "",
  }),
  Object.freeze({
    value: "merge_export",
    label: "Ghép",
    visualStatus: "pending",
    badge: "",
    ariaLabel: "",
    title: "",
  }),
]);

export const DEFAULT_PHASE_PANELS = Object.freeze({
  analyze: Object.freeze({
    phase: "analyze",
    hidden: true,
    ariaLabel: "1. Phân tích",
    ariaLabelledBy: undefined,
    viewProps: null,
  }),
  translate: Object.freeze({
    phase: "translate",
    hidden: true,
    ariaLabel: "2. Dịch kịch bản",
    ariaLabelledBy: undefined,
    viewProps: null,
  }),
  assign_voices: Object.freeze({
    phase: "assign_voices",
    hidden: true,
    ariaLabel: "3. Gán giọng đọc",
    ariaLabelledBy: undefined,
    viewProps: null,
  }),
  synthesize_audio: Object.freeze({
    phase: "synthesize_audio",
    hidden: true,
    ariaLabel: "4. Tạo audio chương",
    ariaLabelledBy: undefined,
    viewProps: null,
  }),
  merge_export: Object.freeze({
    phase: "merge_export",
    hidden: true,
    ariaLabel: "5. Ghép & xuất MP3",
    ariaLabelledBy: undefined,
    viewProps: null,
  }),
});

const EMPTY_ARRAY = Object.freeze([]);
const EMPTY_HANDLERS = Object.freeze({});
const EMPTY_DATASET = Object.freeze({});

/**
 * Immutable SSR-exact initial snapshot for every light-DOM Studio workspace slice.
 * Guarantees byte-for-byte parity between build-time SSR (`renderToString(<StudioShell />)`)
 * and initial client hydration before `session.start()` publishes live state.
 */
export const DEFAULT_WORKSPACE_SNAPSHOT = Object.freeze({
  version: 0,
  readiness: Object.freeze({
    dotClass: "status-dot rail-status-dot",
    mobileDotClass: "status-dot",
    uploadHintText: "",
  }),
  drawers: Object.freeze({
    activeDrawer: null,
    backdropHidden: true,
    libraryOpen: false,
    outputOpen: false,
    railExpanded: "false",
    outputExpanded: "false",
    backgroundInert: false,
    libraryInert: false,
    outputInert: false,
  }),
  projectRail: Object.freeze({
    items: EMPTY_ARRAY,
    handlers: EMPTY_HANDLERS,
  }),
  chapterPane: Object.freeze({
    appendDisabled: true,
    volumeOptions: EMPTY_ARRAY,
    volumeValue: "",
    volumeDisabled: true,
    runPickerHidden: true,
    runOptions: EMPTY_ARRAY,
    runValue: "",
    runDisabled: false,
    chapterListEmptyHidden: true,
    chapterListEmptyText: "Chọn hoặc tạo dự án để xem danh sách chương.",
    chapters: EMPTY_ARRAY,
    chapterHandlers: EMPTY_HANDLERS,
  }),
  readerHeader: Object.freeze({
    projectTitle: "Story Audiobook",
    subtitlePublished: false,
    subtitle: Object.freeze({
      hasChapter: false,
      text: "Nhập tệp EPUB hoặc PDF cục bộ để bắt đầu.",
      durationText: "",
      projectId: "",
      chapterId: "",
      chapterText: "",
      titleAttr: "",
      expanded: false,
    }),
    onToggleChapterInclusionBar: null,
    chapterInclusion: Object.freeze({
      hidden: true,
      excludedPillHidden: true,
      excludedPillText: "Đã bỏ qua",
      isRestore: false,
      label: "Bỏ qua chương",
      disabled: false,
      ariaLabel: undefined,
      title: undefined,
      dataset: EMPTY_DATASET,
    }),
  }),
  edition: Object.freeze({
    hidden: true,
    languageOptions: EMPTY_ARRAY,
    languageValue: "vi",
    languageDisabled: false,
    addLanguage: Object.freeze({
      hidden: true,
      disabled: false,
      options: DEFAULT_EDITION_LANGUAGE_OPTIONS,
      value: "",
      submitDisabled: true,
      submitText: "Thêm bản âm thanh",
    }),
    modeBadge: Object.freeze({
      hidden: true,
      text: "",
      title: undefined,
      className: "edition-chip is-mode",
    }),
    rebuildPill: Object.freeze({
      hidden: true,
      text: "Cần tạo lại",
    }),
    sourceBar: Object.freeze({
      hidden: true,
      className: "edition-source-row",
      statusText: "",
      editToggleHidden: true,
      editToggleDisabled: false,
      editToggleText: "Đổi",
      editToggleExpanded: "false",
      editToggleAriaLabel: undefined,
      controlsHidden: false,
      selectValue: "",
      selectDisabled: false,
      serverSource: "",
      serverScopeKey: "",
      serverSourceVersion: 0,
      customInputHidden: true,
      customInputDisabled: false,
      customInputValue: "",
      confirmVariant: "primary",
      confirmText: "Xác nhận ngôn ngữ gốc",
      confirmDisabled: false,
    }),
  }),
  phases: Object.freeze({
    stripRowHidden: true,
    stripLabel: "Tiến trình 5 bước",
    tabs: DEFAULT_PHASE_TABS,
    selectedIndex: 0,
    selectedPhaseId: "analyze",
    selectionSyncToken: 0,
    panels: DEFAULT_PHASE_PANELS,
    progressWrapHidden: true,
    progressLabel: "Tiến độ bước 1: Phân tích",
    progressDoneLabel: "Hoàn tất ✓",
    specialtyPhaseActive: false,
    translationViewHidden: true,
    voicesViewHidden: true,
  }),
  output: Object.freeze({
    primary: Object.freeze({
      label: "Bắt đầu",
      title: undefined,
      disabled: true,
      pauseMode: false,
      ariaDescribedBy: undefined,
    }),
    phaseAutoChecked: true,
    audioFolder: Object.freeze({
      disabled: true,
      ariaLabel: "Mở thư mục MP3 cục bộ (chưa chọn dự án)",
      title: "Chọn dự án có tệp MP3 để mở thư mục cục bộ.",
    }),
    rerunAll: Object.freeze({
      visible: false,
      disabled: true,
      label: "Chạy lại toàn bộ",
      title: undefined,
      ariaLabel: "Chạy lại toàn bộ",
    }),
    merged: Object.freeze({
      containerHidden: true,
      downloadHidden: true,
      downloadHref: undefined,
      downloadAttr: "",
      downloadText: "Tải tệp MP3 gộp",
      downloadAriaLabel: undefined,
      downloadTitle: undefined,
      downloadDataset: EMPTY_DATASET,
      m4bHidden: true,
      m4bDisabled: false,
      m4bText: "Xuất M4B",
      m4bAriaLabel: undefined,
      m4bTitle: undefined,
      m4bDataset: EMPTY_DATASET,
      playHidden: true,
      playText: "Nghe tệp MP3 gộp",
      playDataset: EMPTY_DATASET,
    }),
    previousExport: Object.freeze({
      hidden: true,
      badgeText: "Bản xuất trước",
      rebuildNoteHidden: true,
      rebuildNoteText: "Cần tạo lại",
      captionHidden: true,
      captionText: "",
      playHidden: true,
      playText: "Nghe bản xuất trước",
      downloadHidden: true,
      downloadHref: undefined,
      downloadAttr: "",
      downloadText: "Tải bản xuất trước",
      downloadAriaLabel: undefined,
      downloadTitle: undefined,
      downloadDataset: EMPTY_DATASET,
    }),
  }),
  jobStatus: Object.freeze({
    hidden: true,
    className: "job-status-box",
    text: "",
    actionsHidden: true,
    actions: EMPTY_ARRAY,
    logsHidden: true,
    logs: EMPTY_ARRAY,
  }),
  sidebarVoices: Object.freeze({
    headingText: "Giọng đọc",
    omniAddWrapHidden: true,
    omniAddBtnDisabled: false,
    editionEngineRowHidden: true,
    editionEngineOptions: EMPTY_ARRAY,
    editionEngineValue: "auto",
    editionEngineDisabled: false,
    voicesEmptyHidden: true,
    voicesEmptyText:
      "Chưa có danh sách nhân vật. Chạy bước 1 (Phân tích) để nhận diện nhân vật.",
    rows: EMPTY_ARRAY,
    onOpenVoiceDialog: null,
  }),
  rerunConfirm: Object.freeze({
    open: false,
    kind: "rerun_all",
    title: "",
    subtitle: "",
    projectName: "",
    showRun: false,
    runText: "",
    showScope: false,
    scopeText: "",
    showEdition: false,
    editionText: "",
    stepsText: "",
    effectNotice: "",
    costNotice: "",
    confirmLabel: "",
  }),
});

export function shallowEqual(a, b) {
  if (Object.is(a, b)) return true;
  if (!a || !b || typeof a !== "object" || typeof b !== "object") return false;
  if (Array.isArray(a) || Array.isArray(b)) {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
    for (let i = 0; i < a.length; i += 1) {
      if (!Object.is(a[i], b[i])) return false;
    }
    return true;
  }
  const keysA = Object.keys(a);
  const keysB = Object.keys(b);
  if (keysA.length !== keysB.length) return false;
  for (let i = 0; i < keysA.length; i += 1) {
    const key = keysA[i];
    if (!Object.prototype.hasOwnProperty.call(b, key) || !Object.is(a[key], b[key])) {
      return false;
    }
  }
  return true;
}

const SLICE_KEYS = Object.freeze(
  Object.keys(DEFAULT_WORKSPACE_SNAPSHOT).filter((k) => k !== "version"),
);

/**
 * Per-app immutable presentation store for the light-DOM Studio workspace shell.
 *
 * Features:
 * - Zero global singletons: each Studio session creates its own store.
 * - Stable frozen snapshots compatible with React 19 `useSyncExternalStore`.
 * - Shared re-entrant flush protection via `portalStore.runWithFlushGuard` when
 *   connected to the single-root portal store.
 * - Coalesced `batch(fn)` updates so multi-slice renders flush once.
 */
export function createWorkspacePresentationStore(options = {}) {
  const portalStore =
    options && options.portalStore && typeof options.portalStore.runWithFlushGuard === "function"
      ? options.portalStore
      : null;

  const listeners = new Set();
  const slices = {};
  for (const key of SLICE_KEYS) {
    slices[key] = DEFAULT_WORKSPACE_SNAPSHOT[key];
  }

  let version = 0;
  let snapshot = DEFAULT_WORKSPACE_SNAPSHOT;
  let batchDepth = 0;
  let dirtyDuringBatch = false;
  let pendingSync = true;
  let mountedConsumers = 0;
  let disposed = false;

  function rebuildSnapshot() {
    version += 1;
    const next = { version };
    for (const key of SLICE_KEYS) {
      next[key] = slices[key];
    }
    snapshot = Object.freeze(next);
    return snapshot;
  }

  function emitListeners() {
    if (listeners.size === 0) return;
    for (const listener of Array.from(listeners)) {
      try {
        listener();
      } catch (_err) {
        // Keep remaining subscribers synchronized.
      }
    }
  }

  function flushCommit(sync) {
    rebuildSnapshot();
    if (listeners.size === 0) return;

    if (portalStore) {
      portalStore.runWithFlushGuard(emitListeners, { allowFlush: Boolean(sync) });
      return;
    }

    const canFlush = Boolean(sync) && mountedConsumers > 0;
    runSyncCommit(emitListeners, { allowFlush: canFlush });
  }

  function scheduleCommit(sync) {
    if (batchDepth > 0) {
      dirtyDuringBatch = true;
      if (sync === false) {
        pendingSync = false;
      }
      return snapshot;
    }
    flushCommit(sync);
    return snapshot;
  }

  function applySliceUpdate(sliceName, updaterOrPartial) {
    if (!Object.prototype.hasOwnProperty.call(slices, sliceName)) {
      return false;
    }
    const prev = slices[sliceName];
    const nextRaw =
      typeof updaterOrPartial === "function"
        ? updaterOrPartial(prev)
        : updaterOrPartial && typeof updaterOrPartial === "object"
          ? { ...prev, ...updaterOrPartial }
          : prev;

    if (!nextRaw || typeof nextRaw !== "object") {
      return false;
    }
    if (shallowEqual(prev, nextRaw)) {
      return false;
    }
    slices[sliceName] = Object.freeze(nextRaw);
    return true;
  }

  function setSlice(sliceName, updaterOrPartial, updateOptions = {}) {
    if (disposed) return snapshot;
    const changed = applySliceUpdate(sliceName, updaterOrPartial);
    if (!changed) return snapshot;
    return scheduleCommit(updateOptions.sync !== false);
  }

  function patch(sliceUpdates, updateOptions = {}) {
    if (disposed || !sliceUpdates || typeof sliceUpdates !== "object") {
      return snapshot;
    }
    let changed = false;
    for (const [sliceName, updater] of Object.entries(sliceUpdates)) {
      if (applySliceUpdate(sliceName, updater)) {
        changed = true;
      }
    }
    if (!changed) return snapshot;
    return scheduleCommit(updateOptions.sync !== false);
  }

  function batch(fn, batchOptions = {}) {
    if (disposed || typeof fn !== "function") return undefined;
    if (batchDepth === 0) {
      dirtyDuringBatch = false;
      pendingSync = batchOptions.sync !== false;
    } else if (batchOptions.sync === false) {
      pendingSync = false;
    }
    batchDepth += 1;
    let result;
    try {
      result = fn();
    } finally {
      batchDepth = Math.max(0, batchDepth - 1);
      if (batchDepth === 0 && dirtyDuringBatch && !disposed) {
        const shouldSync = pendingSync;
        dirtyDuringBatch = false;
        pendingSync = true;
        flushCommit(shouldSync);
      }
    }
    return result;
  }

  function reset(resetOptions = {}) {
    if (disposed) return snapshot;
    let changed = false;
    for (const key of SLICE_KEYS) {
      if (!Object.is(slices[key], DEFAULT_WORKSPACE_SNAPSHOT[key])) {
        slices[key] = DEFAULT_WORKSPACE_SNAPSHOT[key];
        changed = true;
      }
    }
    if (!changed) return snapshot;
    return scheduleCommit(resetOptions.sync !== false);
  }

  function subscribe(listener) {
    if (disposed || typeof listener !== "function") {
      return () => {};
    }
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  }

  function getSnapshot() {
    return snapshot;
  }

  function getServerSnapshot() {
    return DEFAULT_WORKSPACE_SNAPSHOT;
  }

  function getSlice(sliceName) {
    return slices[sliceName];
  }

  function _registerConsumer() {
    mountedConsumers += 1;
    return () => {
      mountedConsumers = Math.max(0, mountedConsumers - 1);
    };
  }

  function dispose() {
    if (disposed) return;
    disposed = true;
    listeners.clear();
    batchDepth = 0;
    dirtyDuringBatch = false;
  }

  return {
    subscribe,
    getSnapshot,
    getServerSnapshot,
    getSlice,
    setSlice,
    patch,
    batch,
    reset,
    dispose,
    isMounted: () => mountedConsumers > 0,
    isDisposed: () => disposed,
    _registerConsumer,
  };
}
