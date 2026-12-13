import { EMPTY_FEEDBACK } from "./feedback.js";
import { runSyncCommit } from "../../../shared/react/syncCommit.js";

/**
 * Explicit per-session presentation model store for Settings, Install/Catalog/Preview,
 * and Studio dialogs (Project, Workflow, OmniVoice).
 *
 * Isolation guarantees:
 * - Stored per session instance in a WeakMap (zero module-global state).
 * - Immutable frozen snapshot with monotonic `version` for React 19 `useSyncExternalStore`.
 * - Explicit `*SyncSeq` counters for imperative-sync form controls (Sakuga inputs/selects,
 *   checkboxes/toggles, details open) so user typing, IME composition, and locale toggles
 *   never clobber dirty DOM values.
 */

const sessionModels = new WeakMap();

const EMPTY_LIST = Object.freeze([]);
const EMPTY_INSTALL_SLOT = Object.freeze({
  visible: false,
  view: null,
  compact: false,
  engine: "",
  context: "",
  defaultTitle: "",
  defaultProgressAriaLabel: "",
  defaultCtaAriaLabel: "",
  showSettingsLink: false,
  settingsLinkLabel: "",
  onOpenSettings: null,
  onInstall: null,
  focusRequestSeq: 0,
  focusFallbackSeq: 0,
  focusFallback: null,
});

function createDefaultOmniOptionalRow() {
  return Object.freeze({
    existingRowHidden: true,
    existingText: "",
    removeWrapHidden: true,
    removeChecked: false,
    removeDisabled: false,
    removeSyncSeq: 0,
  });
}

function createDefaultOmniFileStatus() {
  return Object.freeze({
    text: "Chưa chọn tệp âm thanh",
    className: "omni-file-status",
    clearHidden: true,
    clearDisabled: false,
    clearLabel: "Bỏ chọn",
    clearAriaLabel: "",
  });
}

export function createInitialSettingsPresentationState() {
  return Object.freeze({
    version: 0,
    localeEpoch: 0,

    // Settings page shell & routing visibility
    page: Object.freeze({
      visible: false,
      tab: "ai",
      tabSyncSeq: 0,
      busy: false,
      legacyMigrated: false,
      saveDisabled: true,
      footerStatus: EMPTY_FEEDBACK,
    }),

    // Settings AI tab
    ai: Object.freeze({
      pillState: "",
      pillLabel: "Chưa kiểm tra",
      detail: "",
      scopeBoxHidden: true,
      scope: "global",
      scopeProjectLabel: "Dự án hiện tại",
      scopeHint: "",
      projectBusyNote: "",
      projectBusyNoteHidden: true,
      alsoGlobalHidden: true,
      alsoGlobalChecked: false,
      alsoGlobalSyncSeq: 0,
      apiKeySaved: false,
      apiKeyBadgeText: "",
      apiKeyBadgeClass: "field-badge",
      apiKeyPlaceholder: "Nhập khóa mới; để trống để giữ khóa đã lưu",
      probeFeedback: EMPTY_FEEDBACK,
      // Synced field values — only pushed to DOM when `formSyncSeq` increments
      // (hydration, scope change, clear secrets, reset), never during live IME typing.
      formSyncSeq: 0,
      secretSyncSeq: 0,
      values: Object.freeze({
        baseUrl: "",
        model: "",
        apiKey: "",
        clearApiKey: false,
        apiKeyDisabled: false,
        mode: "prompt",
        reasoning: "medium",
        concurrency: "3",
        streaming: false,
        inputRate: "0",
        outputRate: "0",
      }),
    }),

    // Settings TTS tab
    tts: Object.freeze({
      pillState: "",
      pillLabel: "Chưa kiểm tra",
      detail: "",
      engine: "vieneu",
      engineSyncSeq: 0,
      guidance: "",
      licenseNoteHidden: true,
      detectBundleFeedback: EMPTY_FEEDBACK,
      probeTtsFeedback: EMPTY_FEEDBACK,
      probeFfmpegFeedback: EMPTY_FEEDBACK,
      omniVoicesFeedback: EMPTY_FEEDBACK,
      hfCacheHidden: false,
      hfCacheDisabled: false,
      deviceDisabled: false,
      advancedOpen: false,
      advancedOpenSeq: 0,
      fieldsSyncSeq: 0,
      values: Object.freeze({
        python: "",
        model: "",
        hfCache: "",
        device: "cpu",
      }),
      ffmpeg: Object.freeze({
        pillState: "",
        pillLabel: "Chưa kiểm tra",
        detail: "",
        installCommand: "winget install Gyan.FFmpeg",
        installHidden: true,
      }),
    }),

    // Settings Overview tab
    overview: Object.freeze({
      summary: "",
      note: "",
      components: EMPTY_LIST,
      usageTotalsText: "",
      usageRowsHidden: true,
      usageRows: EMPTY_LIST,
    }),

    // TTS Install card surfaces (Settings, Voice dialog, Sidebar, Phase 3)
    installSlots: Object.freeze({
      settings: EMPTY_INSTALL_SLOT,
      voiceDialog: EMPTY_INSTALL_SLOT,
      sidebar: EMPTY_INSTALL_SLOT,
      phaseAssignVoices: EMPTY_INSTALL_SLOT,
    }),

    // Settings Voice Library, OmniVoice Detail & Preview Player
    voiceLibrary: Object.freeze({
      engine: "vieneu",
      engineLabel: "VieNeu",
      heading: "Thư viện giọng đọc",
      summary: "Chọn giọng đọc trong danh sách rồi bấm Nghe thử.",
      countText: "",
      countHidden: true,
      isOmni: false,
      omniActionsDisabled: false,
      listVisible: false,
      listAriaLabel: "",
      voices: EMPTY_LIST,
      selectedVoiceId: "",
      stateVisible: false,
      stateClassName: "settings-voice-library-state",
      stateMessage: "",
      showRetry: false,
      retryLabel: "",
    }),

    omniDetail: Object.freeze({
      visible: false,
      voiceId: "",
      heading: "",
      lang: "",
      langTags: EMPTY_LIST,
      langTitle: "",
      langHidden: true,
      canEdit: false,
      canDelete: false,
      editLabel: "Sửa giọng",
      editAriaLabel: "",
      deleteLabel: "Xóa giọng",
      deleteAriaLabel: "",
      stateVisible: false,
      stateClassName: "settings-omni-detail-state",
      stateMode: "text",
      stateMessage: "",
      retryLabel: "",
      samplesVisible: false,
      chips: EMPTY_LIST,
      noteVisible: false,
      noteText: "",
    }),

    voicePreview: Object.freeze({
      buttonDisabled: true,
      buttonBusy: false,
      buttonText: "Nghe thử",
      buttonAriaLabel: "",
      playerVisible: false,
      nowText: "",
      stopText: "Dừng",
      audioUrl: "",
      audioAriaLabel: "",
      audioHandlers: null,
      feedback: EMPTY_FEEDBACK,
      feedbackRole: "status",
    }),

    // Project Context Menu & Project Dialogs
    projectContextMenu: Object.freeze({
      open: false,
      projectId: "",
      title: "",
      ariaLabel: "Tùy chọn dự án",
      renameLabel: "Đổi tên",
      deleteLabel: "Xóa dự án",
      disabled: false,
      busyNoteVisible: false,
      busyNoteText: "Dự án đang chạy tác vụ nền.",
    }),

    projectRenameDialog: Object.freeze({
      open: false,
      projectId: "",
      initialTitle: "",
      inputSyncSeq: 0,
      busy: false,
      error: EMPTY_FEEDBACK,
    }),

    projectDeleteDialog: Object.freeze({
      open: false,
      projectId: "",
      title: "",
      busy: false,
      error: EMPTY_FEEDBACK,
    }),

    createProjectDialog: Object.freeze({
      busyUpload: false,
    }),

    projectImportDialog: Object.freeze({
      open: false,
      fileName: "",
      fileSize: 0,
      previewStatus: "idle",
      previewBusy: false,
      submitBusy: false,
      detectedSourceCode: "",
      sourceSelection: "",
      sourceSyncSeq: 0,
      customSourceCode: "",
      customSourceHidden: true,
      customInputSyncSeq: 0,
      audioSelection: "same",
      audioSyncSeq: 0,
      resolvedSourceCode: "",
      resolvedAudioCode: "",
      canonicalAudioForSource: "",
      mode: "incomplete",
      needsExplicitTarget: false,
      canSubmit: false,
      sourceError: EMPTY_FEEDBACK,
      previewError: EMPTY_FEEDBACK,
      submitError: EMPTY_FEEDBACK,
    }),

    // Workflow Dialogs
    voiceDialog: Object.freeze({
      open: false,
      roleKey: "",
      title: "Gán giọng đọc",
      desc: "Chọn giọng đọc cục bộ rồi bấm Lưu giọng để áp dụng, hoặc Hủy để đóng.",
      roleInfo: null,
      omniRowHidden: true,
      omniAddDisabled: false,
      choiceHidden: false,
      lockHidden: false,
      lockDisabled: false,
      lockChecked: false,
      lockSyncSeq: 0,
      selectOptions: EMPTY_LIST,
      selectedVoiceId: "",
      selectDisabled: false,
      selectSyncSeq: 0,
      impactText: "",
      refreshDisabled: false,
      saveHidden: false,
      saveDisabled: false,
      cancelDisabled: false,
      error: EMPTY_FEEDBACK,
    }),

    consentDialog: Object.freeze({
      open: false,
      projectName: "",
      showRun: false,
      runText: "",
      showScope: false,
      scopeText: "",
      showEdition: false,
      editionText: "",
      showPhase: false,
      phaseText: "",
      endpoint: "",
      model: "",
      dataNotice: "",
      costNotice: "",
    }),

    uncertainDialog: Object.freeze({
      open: false,
      targetHidden: true,
      targetText: "",
      itemsHidden: true,
      items: EMPTY_LIST,
      reason: "",
    }),

    singleVoiceDialog: Object.freeze({
      open: false,
      desc: "Áp dụng giọng đã chọn cho tất cả vai trong bản ngôn ngữ hiện tại. Các giọng đã gán trước đó sẽ được thay thế sau khi bạn xác nhận.",
      targetName: "",
      targetMetaHidden: true,
      targetMeta: "",
      error: EMPTY_FEEDBACK,
      busy: false,
    }),

    // OmniVoice Add/Edit & Delete Dialogs
    omniAddVoiceDialog: Object.freeze({
      open: false,
      mode: "create",
      title: "Thêm giọng OmniVoice",
      desc: "Đặt tên và chọn 1–8 tệp Trung tính (tệp đầu làm giọng chính). Vui, Buồn, Giận là tùy chọn và sẽ dùng Trung tính nếu để trống.",
      help: "Hỗ trợ WAV (và MP3, M4A, FLAC, OGG khi có FFmpeg), mỗi tệp 1–20 giây.",
      nameInitial: "",
      nameSyncSeq: 0,
      supportedLanguages: EMPTY_LIST,
      supportedLanguagesSyncSeq: 0,
      neutralRequired: true,
      neutralBadgeText: "Bắt buộc",
      neutralBadgeRequired: true,
      optionalBadgeText: "Tùy chọn",
      existingNeutralHidden: true,
      existingNeutralText: "",
      primaryNeutralHidden: true,
      primaryNeutralDisabled: true,
      primaryNeutralOptions: EMPTY_LIST,
      primaryNeutralValue: "",
      primaryNeutralSyncSeq: 0,
      primaryNeutralHintHidden: true,
      primaryNeutralHint: "",
      optionalRows: Object.freeze({
        happy: createDefaultOmniOptionalRow(),
        sad: createDefaultOmniOptionalRow(),
        angry: createDefaultOmniOptionalRow(),
      }),
      fileStatuses: Object.freeze({
        neutral: createDefaultOmniFileStatus(),
        happy: createDefaultOmniFileStatus(),
        sad: createDefaultOmniFileStatus(),
        angry: createDefaultOmniFileStatus(),
      }),
      busy: false,
      progressHidden: true,
      progressText: "",
      switchBatchHidden: false,
      switchBatchDisabled: false,
      cancelDisabled: false,
      submitDisabled: false,
      submitText: "Thêm giọng",
      error: EMPTY_FEEDBACK,
    }),

    omniDeleteVoiceDialog: Object.freeze({
      open: false,
      name: "",
      metaHidden: true,
      metaText: "",
      busy: false,
      cancelDisabled: false,
      confirmDisabled: false,
      confirmText: "Xóa giọng",
      error: EMPTY_FEEDBACK,
    }),

    m4bExportDialog: Object.freeze({
      open: false,
      busy: false,
      scopeSummary: "",
      titleInitial: "",
      formSyncSeq: 0,
      hasCover: false,
      error: EMPTY_FEEDBACK,
    }),
  });
}

export const INITIAL_SETTINGS_PRESENTATION_STATE = createInitialSettingsPresentationState();

function shallowEqualObjects(a, b) {
  if (Object.is(a, b)) return true;
  if (!a || !b || typeof a !== "object" || typeof b !== "object") return false;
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

export function createSettingsPresentationModel({ portalStore = null } = {}) {
  const listeners = new Set();
  let snapshot = createInitialSettingsPresentationState();
  let disposed = false;
  let activePortalStore = portalStore || null;

  function emitListeners() {
    if (disposed || listeners.size === 0) return;
    for (const listener of [...listeners]) {
      try {
        listener();
      } catch (_err) {
        // Isolate subscriber failures so all mounted panels stay synchronized.
      }
    }
  }

  function emit({ sync = true } = {}) {
    if (disposed || listeners.size === 0) return;
    if (
      sync &&
      activePortalStore &&
      typeof activePortalStore.runWithFlushGuard === "function"
    ) {
      activePortalStore.runWithFlushGuard(emitListeners, { allowFlush: true });
      return;
    }
    runSyncCommit(emitListeners, { allowFlush: Boolean(sync) });
  }

  function setPortalStore(nextStore) {
    activePortalStore = nextStore || null;
  }

  function subscribe(listener) {
    if (typeof listener !== "function") return () => {};
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  }

  function getSnapshot() {
    return snapshot;
  }

  function getServerSnapshot() {
    return INITIAL_SETTINGS_PRESENTATION_STATE;
  }

  function update(updater, options = {}) {
    if (disposed || typeof updater !== "function") return snapshot;
    const patch = updater(snapshot);
    if (!patch || patch === snapshot || typeof patch !== "object") return snapshot;

    let changed = false;
    const next = { ...snapshot };
    for (const [key, value] of Object.entries(patch)) {
      if (key === "version") continue;
      if (!Object.is(snapshot[key], value)) {
        next[key] = value;
        changed = true;
      }
    }
    if (!changed) return snapshot;

    next.version = snapshot.version + 1;
    snapshot = Object.freeze(next);
    emit(options);
    return snapshot;
  }

  function patchSection(sectionKey, partialOrUpdater, options = {}) {
    return update(
      (prev) => {
        const current = prev[sectionKey];
        if (!current || typeof current !== "object") return null;
        const patch =
          typeof partialOrUpdater === "function"
            ? partialOrUpdater(current, prev)
            : partialOrUpdater;
        if (!patch || typeof patch !== "object") return null;
        const merged = Object.freeze({ ...current, ...patch });
        if (shallowEqualObjects(current, merged)) return null;
        return { [sectionKey]: merged };
      },
      options,
    );
  }

  function setInstallSlot(slotKey, nextSlot, options = {}) {
    return update(
      (prev) => {
        const currentSlots = prev.installSlots;
        const currentSlot = currentSlots[slotKey] || EMPTY_INSTALL_SLOT;
        const resolved = nextSlot
          ? Object.freeze({ ...EMPTY_INSTALL_SLOT, ...nextSlot })
          : EMPTY_INSTALL_SLOT;
        if (shallowEqualObjects(currentSlot, resolved)) return null;
        return {
          installSlots: Object.freeze({
            ...currentSlots,
            [slotKey]: resolved,
          }),
        };
      },
      options,
    );
  }

  function bumpLocaleEpoch(epoch, options = {}) {
    return update(
      (prev) => {
        const nextEpoch = Number.isFinite(epoch) ? epoch : prev.localeEpoch + 1;
        if (nextEpoch === prev.localeEpoch) return null;
        return { localeEpoch: nextEpoch };
      },
      options,
    );
  }

  function reset() {
    if (disposed) return snapshot;
    snapshot = createInitialSettingsPresentationState();
    emit();
    return snapshot;
  }

  function dispose() {
    disposed = true;
    listeners.clear();
  }

  return {
    subscribe,
    getSnapshot,
    getServerSnapshot,
    setPortalStore,
    update,
    patchSection,
    setInstallSlot,
    bumpLocaleEpoch,
    reset,
    dispose,
    isDisposed: () => disposed,
  };
}

/**
 * Resolve or lazily initialize the explicit per-session Settings & Dialogs
 * presentation model. Returns `null` when `session` is absent (SSR pass).
 */
export function getSettingsPresentationModel(session) {
  if (!session || typeof session !== "object") return null;
  const portalStore =
    (session.services && session.services.presentation && session.services.presentation.store) ||
    null;
  if (session.settingsPresentation && typeof session.settingsPresentation.getSnapshot === "function") {
    if (portalStore && typeof session.settingsPresentation.setPortalStore === "function") {
      session.settingsPresentation.setPortalStore(portalStore);
    }
    return session.settingsPresentation;
  }
  let model = sessionModels.get(session);
  if (!model) {
    model = createSettingsPresentationModel({ portalStore });
    sessionModels.set(session, model);
  } else if (portalStore && typeof model.setPortalStore === "function") {
    model.setPortalStore(portalStore);
  }
  return model;
}

export function attachSettingsPresentationModel(session, model = null) {
  if (!session || typeof session !== "object") return null;
  const target = model || getSettingsPresentationModel(session) || createSettingsPresentationModel();
  sessionModels.set(session, target);
  if (!session.settingsPresentation) {
    session.settingsPresentation = target;
  }
  return target;
}

export function disposeSettingsPresentationModel(session) {
  if (!session || typeof session !== "object") return;
  const model = session.settingsPresentation || sessionModels.get(session);
  if (model && typeof model.dispose === "function") {
    model.dispose();
  }
  sessionModels.delete(session);
}

export { EMPTY_INSTALL_SLOT };
