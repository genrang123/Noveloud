import { SOURCE_BCP47_RE } from "./constants.js";
import {
  CANONICAL_EDITION_SET,
  formatEditionLanguageLabel,
  formatSourceLanguageLabel,
  normalizePrimaryLanguage,
} from "../../i18n/languages.js";
import { EMPTY_FEEDBACK, createFeedbackDescriptor } from "../settings/presentation/feedback.js";
import {
  patchCreateProjectDialogModel,
  patchProjectImportDialogModel,
} from "../settings/presentation/updaters.js";

export const IMPORT_AUDIO_SAME_VALUE = "same";

const IGNORED_IMPORT_SOURCE_TAGS = new Set([
  "other",
  "unknown",
  "und",
  "zxx",
  "mul",
  "mis",
  "na",
  "nil",
  "xx",
  "xxx",
  "zz",
  "none",
  "default",
  "original",
]);

export function isSupportedImportFilename(filename) {
  const lower = String(filename || "").trim().toLowerCase();
  return lower.endsWith(".epub") || lower.endsWith(".pdf");
}

export function isValidImportSourceCode(raw) {
  const cleaned = String(raw || "").trim();
  if (!cleaned) return false;
  const lower = cleaned.toLowerCase().replace(/_/g, "-");
  if (IGNORED_IMPORT_SOURCE_TAGS.has(lower)) return false;
  const primary = lower.split("-")[0];
  if (IGNORED_IMPORT_SOURCE_TAGS.has(primary)) return false;
  return SOURCE_BCP47_RE.test(cleaned);
}

export function classifyPreviewSourceLanguage(rawSource) {
  const cleaned = typeof rawSource === "string" ? rawSource.trim() : "";
  if (!isValidImportSourceCode(cleaned)) {
    return {
      detectedSourceCode: "",
      sourceSelection: "",
      customSourceCode: "",
    };
  }
  const lower = cleaned.toLowerCase().replace(/_/g, "-");
  if (CANONICAL_EDITION_SET.has(lower)) {
    return {
      detectedSourceCode: lower,
      sourceSelection: lower,
      customSourceCode: "",
    };
  }
  return {
    detectedSourceCode: cleaned,
    sourceSelection: "other",
    customSourceCode: cleaned,
  };
}

export function resolveImportLanguagesState({
  sourceSelection = "",
  customSourceCode = "",
  audioSelection = IMPORT_AUDIO_SAME_VALUE,
} = {}) {
  const sel = String(sourceSelection || "").trim();
  const custom = String(customSourceCode || "").trim();
  const isCustom = sel === "other";

  const resolvedSourceCode = !sel
    ? ""
    : isCustom
      ? (isValidImportSourceCode(custom) ? custom : "")
      : (isValidImportSourceCode(sel) ? sel : "");

  const sourceErrorKey = isCustom && custom && !isValidImportSourceCode(custom)
    ? "Mã ngôn ngữ gốc BCP47 không hợp lệ (vd: fr, ar, pt-BR)."
    : "";

  const sourcePrimary = resolvedSourceCode ? normalizePrimaryLanguage(resolvedSourceCode) : "";
  const canonicalAudioForSource =
    sourcePrimary && CANONICAL_EDITION_SET.has(sourcePrimary) ? sourcePrimary : "";

  const cleanAudioSel = String(audioSelection || "").trim().toLowerCase();
  const audioFollowsBook = !cleanAudioSel || cleanAudioSel === IMPORT_AUDIO_SAME_VALUE;
  const normalizedAudioSelection = audioFollowsBook ? IMPORT_AUDIO_SAME_VALUE : cleanAudioSel;
  const resolvedAudioCode = audioFollowsBook
    ? canonicalAudioForSource
    : (CANONICAL_EDITION_SET.has(cleanAudioSel) ? cleanAudioSel : "");

  const needsExplicitTarget = Boolean(
    resolvedSourceCode && !canonicalAudioForSource && audioFollowsBook,
  );

  let mode = "incomplete";
  if (resolvedSourceCode && resolvedAudioCode) {
    mode = normalizePrimaryLanguage(resolvedSourceCode) === normalizePrimaryLanguage(resolvedAudioCode)
      ? "original"
      : "translation";
  }

  return Object.freeze({
    sourceSelection: sel,
    customSourceCode: custom,
    customSourceHidden: !isCustom,
    audioSelection: normalizedAudioSelection,
    audioFollowsBook,
    resolvedSourceCode,
    resolvedAudioCode,
    canonicalAudioForSource,
    sourceErrorKey,
    needsExplicitTarget,
    mode,
    canSubmit: Boolean(resolvedSourceCode && resolvedAudioCode),
  });
}

export function deriveImportSummaryDescriptor(
  resolved,
  { sourceSelection = "", t = null, locale = "" } = {},
) {
  const tr = typeof t === "function"
    ? t
    : (src, params) => {
        if (!params || typeof params !== "object") return String(src ?? "");
        return String(src ?? "").replace(/\{([a-zA-Z0-9_]+)\}/g, (m, k) =>
          Object.prototype.hasOwnProperty.call(params, k) && params[k] != null ? String(params[k]) : m,
        );
      };

  const sourceLabel = resolved.resolvedSourceCode
    ? formatSourceLanguageLabel(resolved.resolvedSourceCode, { t: tr, locale })
    : "";
  const audioLabel = resolved.resolvedAudioCode
    ? formatEditionLanguageLabel(resolved.resolvedAudioCode, { t: tr, locale })
    : "";

  if (resolved.mode === "original") {
    return {
      mode: "original",
      badgeText: tr("Đọc nguyên tác"),
      badgeClass: "import-mode-badge is-original",
      summaryText: tr(
        "Đọc nguyên tác bằng {audio}: giữ nguyên văn bản gốc ({source}) và bỏ qua bước dịch (4 bước).",
        { audio: audioLabel, source: sourceLabel },
      ),
      audioHintText: "",
    };
  }

  if (resolved.mode === "translation") {
    return {
      mode: "translation",
      badgeText: tr("Dịch và đọc"),
      badgeClass: "import-mode-badge is-translation",
      summaryText: tr(
        "Dịch từ {source} sang {audio}: Studio sẽ chạy đủ 5 bước và tạo bản đọc {audio}.",
        { source: sourceLabel, audio: audioLabel },
      ),
      audioHintText: "",
    };
  }

  if (resolved.needsExplicitTarget) {
    return {
      mode: "incomplete",
      badgeText: tr("Cần chọn ngôn ngữ"),
      badgeClass: "import-mode-badge is-incomplete",
      summaryText: tr("Hãy chọn ngôn ngữ bản âm thanh để tiếp tục."),
      audioHintText: tr(
        "{language} chưa hỗ trợ tạo âm thanh nguyên tác trực tiếp. Hãy chọn ngôn ngữ bản âm thanh để dịch và đọc.",
        { language: sourceLabel },
      ),
    };
  }

  return {
    mode: "incomplete",
    badgeText: tr("Cần chọn ngôn ngữ"),
    badgeClass: "import-mode-badge is-incomplete",
    summaryText:
      sourceSelection === "other"
        ? tr("Hãy nhập mã ngôn ngữ BCP47 hợp lệ cho sách (vd: fr, ar, pt-BR).")
        : tr("Hãy chọn ngôn ngữ sách để xem tóm tắt chế độ đọc hoặc dịch."),
    audioHintText: "",
  };
}

export function formatImportFileMeta(fileName, fileSize, { uiNumber } = {}) {
  const lower = String(fileName || "").trim().toLowerCase();
  const typeLabel = lower.endsWith(".pdf") ? "PDF" : lower.endsWith(".epub") ? "EPUB" : "";
  const fmtNum = typeof uiNumber === "function"
    ? uiNumber
    : (n, opts) => (opts ? Number(n).toLocaleString("vi-VN", opts) : Number(n).toLocaleString("vi-VN"));
  const bytes = Number(fileSize);
  let sizeLabel = "";
  if (Number.isFinite(bytes) && bytes > 0) {
    if (bytes >= 1024 * 1024) {
      sizeLabel = `${fmtNum(bytes / (1024 * 1024), { minimumFractionDigits: 1, maximumFractionDigits: 1 })} MB`;
    } else if (bytes >= 1024) {
      sizeLabel = `${fmtNum(Math.max(1, Math.round(bytes / 1024)))} KB`;
    } else {
      sizeLabel = `${fmtNum(bytes)} B`;
    }
  }
  return [typeLabel, sizeLabel].filter(Boolean).join(" · ");
}

export function createProjectImportModule(ctx) {
  const { state, els, actions, core, dialogOpeners, notify } = ctx;

  function clearImportFileInputValue() {
    if (els.importFileInput) {
      els.importFileInput.value = "";
    }
  }

  function abortActivePreview() {
    if (state.importPreviewAbort) {
      try {
        state.importPreviewAbort.abort();
      } catch (_err) {
        // Ignore abort errors.
      }
      state.importPreviewAbort = null;
    }
    state.importPreviewBusy = false;
  }

  function restoreOpenerOrFallbackFocus(opener) {
    const isVisiblyFocusable = (node) => Boolean(
      node &&
      node.isConnected !== false &&
      !node.hidden &&
      !node.disabled &&
      (typeof actions.isNodeRenderedVisible !== "function" || actions.isNodeRenderedVisible(node)),
    );
    const candidates = [
      opener,
      els.createProjectBtn,
      els.railToggleBtn,
      els.projectTitle,
      els.readerPane,
    ];
    for (const candidate of candidates) {
      if (isVisiblyFocusable(candidate)) {
        core.safeFocus(candidate);
        return;
      }
    }
  }

  function syncPresentation({
    bumpSourceSync = false,
    bumpCustomSync = false,
    bumpAudioSync = false,
    previewError = undefined,
    submitError = undefined,
  } = {}) {
    const pending = state.pendingImport;
    if (!pending) {
      patchProjectImportDialogModel(ctx.settingsPresentation, (prev) => ({
        open: false,
        fileName: "",
        fileSize: 0,
        previewStatus: "idle",
        previewBusy: false,
        submitBusy: false,
        detectedSourceCode: "",
        sourceSelection: "",
        sourceSyncSeq: prev.sourceSyncSeq,
        customSourceCode: "",
        customSourceHidden: true,
        customInputSyncSeq: prev.customInputSyncSeq,
        audioSelection: IMPORT_AUDIO_SAME_VALUE,
        audioSyncSeq: prev.audioSyncSeq,
        resolvedSourceCode: "",
        resolvedAudioCode: "",
        canonicalAudioForSource: "",
        mode: "incomplete",
        needsExplicitTarget: false,
        canSubmit: false,
        sourceError: EMPTY_FEEDBACK,
        previewError: EMPTY_FEEDBACK,
        submitError: EMPTY_FEEDBACK,
      }));
      return null;
    }

    const resolved = resolveImportLanguagesState({
      sourceSelection: pending.sourceSelection,
      customSourceCode: pending.customSourceCode,
      audioSelection: pending.audioSelection,
    });
    const sourceError = resolved.sourceErrorKey
      ? createFeedbackDescriptor("", "error", { i18nKey: resolved.sourceErrorKey })
      : EMPTY_FEEDBACK;
    const canSubmitNow = Boolean(
      pending.previewStatus === "ready" &&
      !state.importPreviewBusy &&
      !state.importSubmitBusy &&
      resolved.canSubmit,
    );

    patchProjectImportDialogModel(ctx.settingsPresentation, (prev) => ({
      open: Boolean(els.projectImportDialog && els.projectImportDialog.open) || prev.open,
      fileName: pending.fileName,
      fileSize: pending.fileSize,
      previewStatus: pending.previewStatus,
      previewBusy: Boolean(state.importPreviewBusy),
      submitBusy: Boolean(state.importSubmitBusy),
      detectedSourceCode: pending.detectedSourceCode || "",
      sourceSelection: pending.sourceSelection,
      sourceSyncSeq: bumpSourceSync ? prev.sourceSyncSeq + 1 : prev.sourceSyncSeq,
      customSourceCode: pending.customSourceCode,
      customSourceHidden: resolved.customSourceHidden,
      customInputSyncSeq: bumpCustomSync ? prev.customInputSyncSeq + 1 : prev.customInputSyncSeq,
      audioSelection: resolved.audioSelection,
      audioSyncSeq: bumpAudioSync ? prev.audioSyncSeq + 1 : prev.audioSyncSeq,
      resolvedSourceCode: resolved.resolvedSourceCode,
      resolvedAudioCode: resolved.resolvedAudioCode,
      canonicalAudioForSource: resolved.canonicalAudioForSource,
      mode: resolved.mode,
      needsExplicitTarget: resolved.needsExplicitTarget,
      canSubmit: canSubmitNow,
      sourceError,
      previewError: previewError !== undefined ? previewError : prev.previewError,
      submitError: submitError !== undefined ? submitError : prev.submitError,
    }));

    return resolved;
  }

  function focusReadyControlIfDialogIdle() {
    const doc = core.getDoc();
    const active = doc ? doc.activeElement : null;
    const insideOtherControl = Boolean(
      active &&
      active !== doc.body &&
      active !== els.projectImportDialog &&
      els.projectImportDialog &&
      typeof els.projectImportDialog.contains === "function" &&
      els.projectImportDialog.contains(active) &&
      active !== els.projectImportCancelBtn &&
      active !== els.projectImportChooseAnotherBtn,
    );
    if (!insideOtherControl && els.projectImportSourceSelect) {
      core.safeFocus(els.projectImportSourceSelect);
    }
  }

  async function runImportPreviewRequest(reqSeq) {
    const pending = state.pendingImport;
    if (!pending || !pending.file || state.disposed) return;
    const file = pending.file;

    abortActivePreview();
    const controller = typeof AbortController === "function" ? new AbortController() : null;
    state.importPreviewAbort = controller;
    state.importPreviewBusy = true;
    pending.previewStatus = "loading";
    syncPresentation({
      previewError: EMPTY_FEEDBACK,
      submitError: EMPTY_FEEDBACK,
    });
    notify();

    try {
      const payload = await actions.apiRequest("/api/projects/import-preview", {
        method: "POST",
        headers: {
          "Content-Type": "application/octet-stream",
          "X-File-Name": encodeURIComponent(file.name),
        },
        body: file,
        signal: controller ? controller.signal : undefined,
      });
      if (
        state.disposed ||
        reqSeq !== state.importPreviewSeq ||
        !state.pendingImport ||
        state.pendingImport.file !== file
      ) {
        return;
      }

      state.importPreviewAbort = null;
      state.importPreviewBusy = false;

      const classified = classifyPreviewSourceLanguage(payload ? payload.source_language : null);
      pending.previewStatus = "ready";
      pending.detectedSourceCode = classified.detectedSourceCode;
      pending.sourceSelection = classified.sourceSelection;
      pending.customSourceCode = classified.customSourceCode;
      pending.audioSelection = IMPORT_AUDIO_SAME_VALUE;

      syncPresentation({
        bumpSourceSync: true,
        bumpCustomSync: true,
        bumpAudioSync: true,
        previewError: EMPTY_FEEDBACK,
        submitError: EMPTY_FEEDBACK,
      });
      notify();
      focusReadyControlIfDialogIdle();
    } catch (err) {
      if (
        (err && err.name === "AbortError") ||
        state.disposed ||
        reqSeq !== state.importPreviewSeq ||
        !state.pendingImport ||
        state.pendingImport.file !== file
      ) {
        return;
      }
      state.importPreviewAbort = null;
      state.importPreviewBusy = false;
      pending.previewStatus = "error";
      const errDesc = err && err.message
        ? createFeedbackDescriptor(err.message, "error")
        : createFeedbackDescriptor("", "error", {
            i18nKey: "Không thể đọc thông tin ngôn ngữ từ tệp sách.",
          });
      syncPresentation({ previewError: errDesc });
      notify();
      core.safeFocus(els.projectImportPreviewRetryBtn || els.projectImportCancelBtn);
    }
  }

  async function startBookImportPreview(file, opts = {}) {
    if (!file || state.disposed || state.importSubmitBusy || state.busyUpload) return;
    if (!isSupportedImportFilename(file.name)) {
      clearImportFileInputValue();
      core.showToast(core.t("Chỉ hỗ trợ tệp định dạng .epub hoặc .pdf."), "error");
      return;
    }

    const createWasOpen = Boolean(els.createDialog && els.createDialog.open);
    const importAlreadyOpen = Boolean(els.projectImportDialog && els.projectImportDialog.open);
    const inheritedOpener =
      opts.opener ||
      (importAlreadyOpen && (state.pendingImport?.opener || dialogOpeners.get(els.projectImportDialog))) ||
      (createWasOpen && dialogOpeners.get(els.createDialog)) ||
      els.createProjectBtn;

    actions.closeDrawers({ restoreFocus: false });
    if (createWasOpen) {
      core.closeModalAndRestoreFocus(els.createDialog, { restoreFocus: false });
    }

    clearImportFileInputValue();
    abortActivePreview();
    const reqSeq = ++state.importPreviewSeq;

    state.pendingImport = {
      file,
      fileName: file.name || "",
      fileSize: Number(file.size) || 0,
      opener: inheritedOpener || null,
      previewStatus: "loading",
      detectedSourceCode: "",
      sourceSelection: "",
      customSourceCode: "",
      audioSelection: IMPORT_AUDIO_SAME_VALUE,
    };

    syncPresentation({
      bumpSourceSync: true,
      bumpCustomSync: true,
      bumpAudioSync: true,
      previewError: EMPTY_FEEDBACK,
      submitError: EMPTY_FEEDBACK,
    });
    if (els.projectImportDialog && !els.projectImportDialog.open) {
      core.openModalWithReturnFocus(els.projectImportDialog, {
        opener: inheritedOpener,
        initialFocus: els.projectImportCancelBtn || els.projectImportDialog,
      });
    } else if (inheritedOpener && els.projectImportDialog) {
      dialogOpeners.set(els.projectImportDialog, inheritedOpener);
    }
    notify();

    await runImportPreviewRequest(reqSeq);
  }

  function handleImportPreviewRetry() {
    if (
      state.disposed ||
      state.importPreviewBusy ||
      state.importSubmitBusy ||
      state.busyUpload ||
      !state.pendingImport ||
      !state.pendingImport.file
    ) {
      return;
    }
    const reqSeq = ++state.importPreviewSeq;
    runImportPreviewRequest(reqSeq);
  }

  function handleImportChooseAnotherFile() {
    if (state.disposed || state.importSubmitBusy || state.busyUpload || !els.importFileInput) {
      return;
    }
    clearImportFileInputValue();
    if (typeof els.importFileInput.click === "function") {
      els.importFileInput.click();
    }
  }

  function handleImportSourceLanguageChange(rawValue) {
    const pending = state.pendingImport;
    if (
      state.disposed ||
      !pending ||
      pending.previewStatus !== "ready" ||
      state.importPreviewBusy ||
      state.importSubmitBusy
    ) {
      return;
    }
    const nextVal = rawValue !== undefined
      ? String(rawValue)
      : String((els.projectImportSourceSelect && els.projectImportSourceSelect.value) || "");
    pending.sourceSelection = nextVal.trim();
    syncPresentation({ submitError: EMPTY_FEEDBACK });
    if (pending.sourceSelection === "other" && els.projectImportSourceCustomInput) {
      const focusCustom = () => {
        if (!state.disposed && els.projectImportSourceCustomInput && !els.projectImportSourceCustomInput.hidden) {
          core.safeFocus(els.projectImportSourceCustomInput);
        }
      };
      if (typeof queueMicrotask === "function") {
        queueMicrotask(focusCustom);
      } else {
        focusCustom();
      }
    }
  }

  function handleImportSourceCustomInput(rawValue) {
    const pending = state.pendingImport;
    if (
      state.disposed ||
      !pending ||
      pending.previewStatus !== "ready" ||
      state.importPreviewBusy ||
      state.importSubmitBusy
    ) {
      return;
    }
    const nextVal = rawValue !== undefined
      ? String(rawValue)
      : String((els.projectImportSourceCustomInput && els.projectImportSourceCustomInput.value) || "");
    pending.customSourceCode = nextVal;
    syncPresentation({ submitError: EMPTY_FEEDBACK });
  }

  function handleImportAudioLanguageChange(rawValue) {
    const pending = state.pendingImport;
    if (
      state.disposed ||
      !pending ||
      pending.previewStatus !== "ready" ||
      state.importPreviewBusy ||
      state.importSubmitBusy
    ) {
      return;
    }
    const nextVal = rawValue !== undefined
      ? String(rawValue)
      : String((els.projectImportAudioSelect && els.projectImportAudioSelect.value) || "");
    pending.audioSelection = nextVal.trim().toLowerCase() || IMPORT_AUDIO_SAME_VALUE;
    syncPresentation({ submitError: EMPTY_FEEDBACK });
  }

  function closeProjectImportDialog({ restoreFocus = true, force = false } = {}) {
    if (state.importSubmitBusy && !force) return;
    abortActivePreview();
    state.importPreviewSeq += 1;
    const opener =
      (state.pendingImport && state.pendingImport.opener) ||
      (els.projectImportDialog ? dialogOpeners.get(els.projectImportDialog) : null) ||
      els.createProjectBtn;
    state.pendingImport = null;
    clearImportFileInputValue();
    syncPresentation({
      previewError: EMPTY_FEEDBACK,
      submitError: EMPTY_FEEDBACK,
    });
    if (els.projectImportDialog) {
      core.closeModalAndRestoreFocus(els.projectImportDialog, { restoreFocus: false });
      core.syncToastHost();
      if (restoreFocus) {
        restoreOpenerOrFallbackFocus(opener);
      }
    }
    notify();
  }

  function handleProjectImportDialogCancel(event) {
    if (state.importSubmitBusy) {
      if (event && typeof event.preventDefault === "function") {
        event.preventDefault();
      }
      return;
    }
    if (event && typeof event.preventDefault === "function") {
      event.preventDefault();
    }
    closeProjectImportDialog({ restoreFocus: true });
  }

  async function handleProjectImportSubmit(event) {
    if (event && typeof event.preventDefault === "function") {
      event.preventDefault();
    }
    if (
      state.disposed ||
      state.importSubmitBusy ||
      state.importPreviewBusy ||
      state.busyUpload
    ) {
      return;
    }

    const pending = state.pendingImport;
    if (!pending || !pending.file || pending.previewStatus !== "ready") {
      return;
    }

    const resolved = resolveImportLanguagesState(pending);
    if (!resolved.resolvedSourceCode) {
      const msgKey = resolved.sourceErrorKey || "Hãy chọn ngôn ngữ sách trước khi tiếp tục.";
      syncPresentation({
        submitError: createFeedbackDescriptor("", "error", { i18nKey: msgKey }),
      });
      core.safeFocus(
        pending.sourceSelection === "other"
          ? (els.projectImportSourceCustomInput || els.projectImportSourceSelect)
          : els.projectImportSourceSelect,
      );
      return;
    }
    if (!resolved.resolvedAudioCode) {
      syncPresentation({
        submitError: createFeedbackDescriptor("", "error", {
          i18nKey: "Hãy chọn ngôn ngữ bản âm thanh để tiếp tục.",
        }),
      });
      core.safeFocus(els.projectImportAudioSelect);
      return;
    }

    const submitSeq = ++state.importSubmitSeq;
    const controller = typeof AbortController === "function" ? new AbortController() : null;
    state.importSubmitAbort = controller;
    state.importSubmitBusy = true;
    state.busyUpload = true;
    patchCreateProjectDialogModel(ctx.settingsPresentation, { busyUpload: true });
    syncPresentation({ submitError: EMPTY_FEEDBACK });
    notify();
    actions.renderReaderHeader(state.projectDetail, actions.getSelectedChapter(state.projectDetail));
    actions.renderOutputPane(state.projectDetail);
    core.showToast(core.t('Đang nhập "{name}"…', { name: pending.file.name }));

    try {
      const detail = await actions.apiRequest("/api/projects", {
        method: "POST",
        headers: {
          "Content-Type": "application/octet-stream",
          "X-File-Name": encodeURIComponent(pending.file.name),
          "X-Source-Language": resolved.resolvedSourceCode,
          "X-Audio-Language": resolved.resolvedAudioCode,
        },
        body: pending.file,
        signal: controller ? controller.signal : undefined,
      });
      if (state.disposed || submitSeq !== state.importSubmitSeq) return;

      state.importSubmitAbort = null;
      state.importSubmitBusy = false;
      state.busyUpload = false;
      patchCreateProjectDialogModel(ctx.settingsPresentation, { busyUpload: false });
      closeProjectImportDialog({ restoreFocus: false, force: true });
      await actions.activateImportedProjectDetail(detail, "import");
    } catch (err) {
      if (
        (err && err.name === "AbortError") ||
        state.disposed ||
        submitSeq !== state.importSubmitSeq
      ) {
        return;
      }
      state.importSubmitAbort = null;
      state.importSubmitBusy = false;
      state.busyUpload = false;
      patchCreateProjectDialogModel(ctx.settingsPresentation, { busyUpload: false });
      core.showToast("");
      const errDesc = err && err.message
        ? createFeedbackDescriptor(err.message, "error")
        : createFeedbackDescriptor("", "error", { i18nKey: "Không thể nhập tệp sách." });
      syncPresentation({ submitError: errDesc });
      notify();
      actions.renderVolumeAndChapters(state.projectDetail);
      actions.renderReaderHeader(state.projectDetail, actions.getSelectedChapter(state.projectDetail));
      actions.renderOutputPane(state.projectDetail);
      core.safeFocus(els.projectImportSubmitBtn || els.projectImportSourceSelect);
    }
  }

  function rerenderOpenProjectImportDialogLocalized() {
    if (!els.projectImportDialog || !els.projectImportDialog.open || !state.pendingImport) {
      return;
    }
    syncPresentation();
  }

  return {
    startBookImportPreview,
    handleImportPreviewRetry,
    handleImportChooseAnotherFile,
    handleImportSourceLanguageChange,
    handleImportSourceCustomInput,
    handleImportAudioLanguageChange,
    handleProjectImportSubmit,
    handleProjectImportDialogCancel,
    closeProjectImportDialog,
    rerenderOpenProjectImportDialogLocalized,
  };
}
