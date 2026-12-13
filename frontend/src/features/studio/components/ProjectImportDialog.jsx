import React, { useMemo } from "react";
import {
  BASE_LANGUAGE_KEYS,
  CANONICAL_EDITION_LANGUAGES,
  EDITION_LANGUAGE_KEYS,
  formatEditionLanguageLabel,
  useI18n,
  useLocalizedRootRef,
  useLocalizedSakugaSelectRef,
} from "../../../i18n/index.jsx";
import {
  composeRefs,
  useFeedbackText,
  useSettingsPresentation,
  useSettingsSession,
  useSyncedControlValue,
  useSyncedSelectOptions,
} from "../../settings/presentation/index.js";
import { bindStudioControlProps, useUploadAndProjectEvents } from "../StudioEvents.jsx";
import {
  IMPORT_AUDIO_SAME_VALUE,
  deriveImportSummaryDescriptor,
  formatImportFileMeta,
  resolveImportLanguagesState,
} from "../projectImport.js";

export function ProjectImportDialog() {
  const { t, locale, number: uiNumber } = useI18n();
  const projectEvents = useUploadAndProjectEvents();
  const session = useSettingsSession();
  const imp = useSettingsPresentation((snap) => snap.projectImportDialog);

  const previewErrorText = useFeedbackText(imp.previewError);
  const sourceErrorText = useFeedbackText(imp.sourceError);
  const submitErrorText = useFeedbackText(imp.submitError);

  const hasSession = Boolean(session);
  const previewBusy = Boolean(hasSession && imp.previewBusy);
  const submitBusy = Boolean(hasSession && imp.submitBusy);
  const isPreviewError = Boolean(hasSession && imp.previewStatus === "error");
  const isReady = Boolean(hasSession && imp.previewStatus === "ready");
  const fieldsDisabled = Boolean(previewBusy || submitBusy || isPreviewError || !isReady);

  const resolvedState = useMemo(() => {
    if (!hasSession) return null;
    return resolveImportLanguagesState({
      sourceSelection: imp.sourceSelection,
      customSourceCode: imp.customSourceCode,
      audioSelection: imp.audioSelection,
    });
  }, [hasSession, imp.sourceSelection, imp.customSourceCode, imp.audioSelection]);

  const summaryDesc = useMemo(() => {
    if (!hasSession || !isReady || !resolvedState) return null;
    return deriveImportSummaryDescriptor(resolvedState, {
      sourceSelection: imp.sourceSelection,
      t,
      locale,
    });
  }, [hasSession, isReady, resolvedState, imp.sourceSelection, t, locale]);

  const canonicalAudio = hasSession && resolvedState ? resolvedState.canonicalAudioForSource : "";
  const canonicalAudioLabel = canonicalAudio
    ? formatEditionLanguageLabel(canonicalAudio, { t, locale })
    : "";
  const sameOptionLabel = canonicalAudioLabel
    ? t("Giống ngôn ngữ sách ({language})", { language: canonicalAudioLabel })
    : t("Giống ngôn ngữ sách");

  const sourceOptionsSig = useMemo(
    () =>
      [
        `empty:${t("Chọn ngôn ngữ gốc…")}`,
        ...CANONICAL_EDITION_LANGUAGES.map((code) => `${code}:${t(BASE_LANGUAGE_KEYS[code] || code)}`),
        `other:${t("Ngôn ngữ khác (mã BCP47)…")}`,
      ].join("\u0001"),
    [t],
  );

  const audioOptionsSig = useMemo(
    () =>
      [
        `${IMPORT_AUDIO_SAME_VALUE}:${sameOptionLabel}`,
        ...CANONICAL_EDITION_LANGUAGES.map((code) => `${code}:${t(EDITION_LANGUAGE_KEYS[code] || code)}`),
      ].join("\u0001"),
    [t, sameOptionLabel],
  );

  const dialogProps = bindStudioControlProps(projectEvents, "projectImportDialog");
  const dialogRef = useLocalizedRootRef(dialogProps.ref);

  const sourceSelectProps = bindStudioControlProps(projectEvents, "projectImportSourceSelect");
  const sourceSyncRef = useSyncedSelectOptions(
    sourceOptionsSig,
    imp.sourceSelection,
    fieldsDisabled,
    hasSession ? imp.sourceSyncSeq : 0,
  );
  const sourceSelectRef = useLocalizedSakugaSelectRef(
    composeRefs(sourceSelectProps.ref, sourceSyncRef),
  );

  const customInputProps = bindStudioControlProps(projectEvents, "projectImportSourceCustomInput");
  const customInputSyncRef = useSyncedControlValue(
    imp.customSourceCode,
    hasSession ? imp.customInputSyncSeq : 0,
    { disabled: fieldsDisabled },
  );

  const audioSelectProps = bindStudioControlProps(projectEvents, "projectImportAudioSelect");
  const audioSyncRef = useSyncedSelectOptions(
    audioOptionsSig,
    imp.audioSelection,
    fieldsDisabled,
    hasSession ? imp.audioSyncSeq : 0,
  );
  const audioSelectRef = useLocalizedSakugaSelectRef(
    composeRefs(audioSelectProps.ref, audioSyncRef),
  );

  const fileMetaText = hasSession
    ? formatImportFileMeta(imp.fileName, imp.fileSize, { uiNumber })
    : "";

  const sourceHintText = useMemo(() => {
    if (!hasSession || !isReady) return "";
    if (imp.detectedSourceCode) {
      return t("Đã tự nhận diện từ siêu dữ liệu EPUB.");
    }
    return t("Chưa nhận diện được tự động; hãy chọn ngôn ngữ sách.");
  }, [hasSession, isReady, imp.detectedSourceCode, t]);

  const audioHintText = summaryDesc ? summaryDesc.audioHintText : "";
  const canSubmit = Boolean(hasSession && imp.canSubmit && !previewBusy && !submitBusy);
  const showCustomInput = Boolean(hasSession && !imp.customSourceHidden);
  const showSummary = Boolean(hasSession && isReady && summaryDesc);

  return (
    <dialog
      id="project-import-dialog"
      className="modal-dialog modal-project-import"
      aria-labelledby="project-import-title"
      aria-describedby="project-import-desc"
      {...dialogProps}
      ref={dialogRef}
    >
      <form
        id="project-import-form"
        className="modal-form flex flex-col"
        noValidate
        aria-busy={hasSession ? (previewBusy || submitBusy ? "true" : "false") : undefined}
        {...bindStudioControlProps(projectEvents, "projectImportForm")}
      >
        <header className="modal-header shrink-0">
          <h2 id="project-import-title" className="modal-title" data-i18n="">
            {t("Xác nhận nhập sách mới")}
          </h2>
          <p id="project-import-desc" className="modal-subtitle" data-i18n="">
            {t("Chọn ngôn ngữ sách và ngôn ngữ bản âm thanh trước khi tạo dự án.")}
          </p>
        </header>

        <div className="modal-body flex min-h-0 flex-1 flex-col overflow-y-auto">
          <div id="project-import-file-card" className="import-file-card">
            <div className="import-file-info min-w-0 flex-1">
              <p id="project-import-file-name" className="import-file-name">
                {hasSession ? imp.fileName : ""}
              </p>
              <p
                id="project-import-file-meta"
                className="import-file-meta"
                hidden={!hasSession || !fileMetaText}
              >
                {fileMetaText}
              </p>
            </div>
            <sakuga-studio-button
              variant="secondary"
              size="sm"
              sfx="none"
              disabled={submitBusy || undefined}
            >
              <button
                id="project-import-choose-another-btn"
                type="button"
                disabled={submitBusy}
                aria-label={t("Chọn tệp sách khác")}
                data-i18n=""
                data-i18n-attrs="aria-label"
                {...bindStudioControlProps(projectEvents, "projectImportChooseAnotherBtn")}
              >
                {t("Chọn tệp khác…")}
              </button>
            </sakuga-studio-button>
          </div>

          <div
            id="project-import-preview-loading"
            className="omni-add-voice-progress"
            role="status"
            aria-live="polite"
            hidden={!hasSession || !previewBusy}
          >
            <span className="omni-add-voice-progress-text" data-i18n="">
              {t("Đang đọc thông tin ngôn ngữ của sách…")}
            </span>
          </div>

          <div
            id="project-import-preview-error-box"
            className="import-retry-box"
            hidden={!hasSession || !isPreviewError}
          >
            <div
              id="project-import-preview-error"
              className="inline-feedback tone-error"
              role="alert"
            >
              {hasSession ? previewErrorText : ""}
            </div>
            <div className="import-retry-actions">
              <sakuga-studio-button
                variant="secondary"
                size="sm"
                sfx="none"
                disabled={previewBusy || submitBusy || undefined}
              >
                <button
                  id="project-import-preview-retry-btn"
                  type="button"
                  disabled={previewBusy || submitBusy}
                  data-i18n=""
                  {...bindStudioControlProps(projectEvents, "projectImportPreviewRetryBtn")}
                >
                  {t("Thử lại")}
                </button>
              </sakuga-studio-button>
            </div>
          </div>

          <div id="project-import-source-field" className="form-field flex min-w-0 flex-col">
            <label
              className="field-label"
              htmlFor="project-import-source-select"
              data-i18n=""
            >
              {t("Ngôn ngữ sách")}
            </label>
            <sakuga-select
              id="project-import-source-select"
              className="import-lang-select"
              label={t("Ngôn ngữ sách")}
              data-i18n-attrs="label"
              disabled={fieldsDisabled || undefined}
              {...sourceSelectProps}
              ref={sourceSelectRef}
            >
              <option value="" data-i18n="">
                {t("Chọn ngôn ngữ gốc…")}
              </option>
              {CANONICAL_EDITION_LANGUAGES.map((code) => (
                <option key={code} value={code} data-i18n="">
                  {t(BASE_LANGUAGE_KEYS[code] || code)}
                </option>
              ))}
              <option value="other" data-i18n="">
                {t("Ngôn ngữ khác (mã BCP47)…")}
              </option>
            </sakuga-select>
            <p
              id="project-import-source-hint"
              className="field-hint m-0"
              hidden={!hasSession || !sourceHintText}
            >
              {sourceHintText}
            </p>
            <div
              id="project-import-source-custom-wrap"
              className="import-custom-source-wrap"
              hidden={!showCustomInput}
            >
              <label
                className="sr-only"
                htmlFor="project-import-source-custom-input"
                data-i18n=""
              >
                {t("Mã ngôn ngữ gốc BCP47")}
              </label>
              <input
                id="project-import-source-custom-input"
                className="studio-text-input"
                type="text"
                autoComplete="off"
                spellCheck={false}
                maxLength={32}
                placeholder={t("Mã BCP47 (vd: fr, ar, pt-BR)")}
                aria-label={t("Mã ngôn ngữ gốc BCP47")}
                aria-invalid={sourceErrorText ? "true" : undefined}
                aria-describedby={sourceErrorText ? "project-import-source-error" : undefined}
                data-i18n-attrs="placeholder,aria-label"
                hidden={!showCustomInput}
                disabled={fieldsDisabled}
                {...customInputProps}
                ref={composeRefs(customInputProps.ref, customInputSyncRef)}
              />
            </div>
            <div
              id="project-import-source-error"
              className="inline-feedback tone-error"
              role="alert"
              hidden={!hasSession || !sourceErrorText}
            >
              {hasSession ? sourceErrorText : ""}
            </div>
          </div>

          <div id="project-import-audio-field" className="form-field flex min-w-0 flex-col">
            <label
              className="field-label"
              htmlFor="project-import-audio-select"
              data-i18n=""
            >
              {t("Ngôn ngữ bản âm thanh")}
            </label>
            <sakuga-select
              id="project-import-audio-select"
              className="import-lang-select"
              label={t("Ngôn ngữ bản âm thanh")}
              data-i18n-attrs="label"
              disabled={fieldsDisabled || undefined}
              {...audioSelectProps}
              ref={audioSelectRef}
            >
              <option
                value={IMPORT_AUDIO_SAME_VALUE}
                data-i18n={hasSession && canonicalAudioLabel ? undefined : ""}
              >
                {sameOptionLabel}
              </option>
              {CANONICAL_EDITION_LANGUAGES.map((code) => (
                <option key={code} value={code} data-i18n="">
                  {t(EDITION_LANGUAGE_KEYS[code] || code)}
                </option>
              ))}
            </sakuga-select>
            <div
              id="project-import-audio-hint"
              className="inline-feedback tone-warning"
              role="status"
              aria-live="polite"
              hidden={!hasSession || !audioHintText}
            >
              {audioHintText}
            </div>
          </div>

          <section
            id="project-import-summary"
            className={
              summaryDesc
                ? `import-summary-box is-${summaryDesc.mode}`
                : "import-summary-box is-incomplete"
            }
            role="status"
            aria-live="polite"
            hidden={!showSummary}
          >
            <div className="import-summary-head">
              <span
                id="project-import-mode-badge"
                className={summaryDesc ? summaryDesc.badgeClass : "import-mode-badge is-incomplete"}
                data-i18n={hasSession ? undefined : ""}
              >
                {summaryDesc ? summaryDesc.badgeText : t("Cần chọn ngôn ngữ")}
              </span>
            </div>
            <p id="project-import-summary-text" className="import-summary-text">
              {summaryDesc ? summaryDesc.summaryText : ""}
            </p>
          </section>

          <div
            id="project-import-submit-progress"
            className="omni-add-voice-progress"
            role="status"
            aria-live="polite"
            hidden={!hasSession || !submitBusy}
          >
            <span className="omni-add-voice-progress-text" data-i18n="">
              {t("Đang tạo bản âm thanh từ tệp đã chọn…")}
            </span>
          </div>

          <div
            id="project-import-submit-error"
            className="inline-feedback tone-error"
            role="alert"
            hidden={!hasSession || !submitErrorText}
          >
            {hasSession ? submitErrorText : ""}
          </div>
        </div>

        <footer className="modal-footer flex shrink-0 items-center justify-end gap-2">
          <sakuga-studio-button variant="secondary" sfx="none" disabled={submitBusy || undefined}>
            <button
              id="project-import-cancel-btn"
              type="button"
              disabled={submitBusy}
              data-i18n=""
              {...bindStudioControlProps(projectEvents, "projectImportCancelBtn")}
            >
              {t("Hủy")}
            </button>
          </sakuga-studio-button>
          <sakuga-studio-button variant="primary" sfx="none" disabled={!canSubmit || undefined}>
            <button
              id="project-import-submit-btn"
              type="submit"
              disabled={!canSubmit}
              data-i18n={hasSession ? undefined : ""}
            >
              {submitBusy ? t("Đang tạo bản âm thanh…") : t("Tạo bản âm thanh")}
            </button>
          </sakuga-studio-button>
        </footer>
      </form>
    </dialog>
  );
}
