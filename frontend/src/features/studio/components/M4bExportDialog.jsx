import React from "react";
import { bindStudioControlProps, useWorkspaceAndOutputEvents } from "../StudioEvents.jsx";
import {
  composeRefs,
  useFeedbackText,
  useSettingsPresentation,
  useSettingsSession,
  useSyncedControlValue,
} from "../../settings/presentation/index.js";
import { useI18n, useLocalizedRootRef } from "../../../i18n/index.jsx";

export function M4bExportDialog() {
  const { t } = useI18n();
  const workspaceEvents = useWorkspaceAndOutputEvents();
  const session = useSettingsSession();
  const m4b = useSettingsPresentation((snap) => snap.m4bExportDialog);
  const errorText = useFeedbackText(m4b.error);

  const hasSession = Boolean(session);
  const busy = Boolean(hasSession && m4b.busy);

  const dialogProps = bindStudioControlProps(workspaceEvents, "m4bExportDialog");
  const dialogRef = useLocalizedRootRef(dialogProps.ref);

  const titleProps = bindStudioControlProps(workspaceEvents, "m4bTitleInput");
  const titleSyncRef = useSyncedControlValue(m4b.titleInitial, hasSession ? m4b.formSyncSeq : 0, {
    disabled: hasSession ? m4b.busy : undefined,
  });

  return (
    <dialog
      id="m4b-export-dialog"
      className="modal-dialog modal-m4b-export"
      aria-labelledby="m4b-export-title"
      aria-describedby="m4b-export-desc"
      {...dialogProps}
      ref={dialogRef}
    >
      <form
        id="m4b-export-form"
        className="modal-form flex flex-col"
        noValidate
        aria-busy={hasSession ? (busy ? "true" : "false") : undefined}
        {...bindStudioControlProps(workspaceEvents, "m4bExportForm")}
      >
        <header className="modal-header shrink-0">
          <h2 id="m4b-export-title" className="modal-title" data-i18n="">
            {t("Xuất sách nói M4B")}
          </h2>
          <p id="m4b-export-desc" className="modal-subtitle" data-i18n="">
            {t("Đóng gói bản MP3 gộp hiện tại thành tệp .m4b có mục lục chương và ảnh bìa tùy chọn.")}
          </p>
        </header>

        <div className="modal-body flex min-h-0 flex-1 flex-col overflow-y-auto">
          <p id="m4b-export-scope" className="m4b-export-scope" hidden={!hasSession || !m4b.scopeSummary}>
            {hasSession ? m4b.scopeSummary : ""}
          </p>

          <div className="form-field flex min-w-0 flex-col">
            <label className="field-label" htmlFor="m4b-title-input" data-i18n="">
              {t("Tiêu đề sách nói")}
            </label>
            <input
              id="m4b-title-input"
              className="studio-text-input"
              type="text"
              name="title"
              autoComplete="off"
              aria-describedby="m4b-title-hint"
              placeholder={t("Nhập tiêu đề sách nói")}
              data-i18n-attrs="placeholder"
              disabled={busy}
              {...titleProps}
              ref={composeRefs(titleProps.ref, titleSyncRef)}
            />
            <p id="m4b-title-hint" className="field-hint m-0" data-i18n="">
              {t("Để trống để dùng tên từ EPUB; nếu không có, dùng tên dự án.")}
            </p>
          </div>

          <div className="form-grid-2 grid gap-3">
            <div className="form-field flex min-w-0 flex-col">
              <label className="field-label" htmlFor="m4b-author-input" data-i18n="">
                {t("Tác giả")}
              </label>
              <input
                id="m4b-author-input"
                className="studio-text-input"
                type="text"
                name="author"
                autoComplete="off"
                placeholder={t("Tùy chọn (vd: Kim Dung)")}
                data-i18n-attrs="placeholder"
                disabled={busy}
              />
            </div>

            <div className="form-field flex min-w-0 flex-col">
              <label className="field-label" htmlFor="m4b-narrator-input" data-i18n="">
                {t("Người đọc")}
              </label>
              <input
                id="m4b-narrator-input"
                className="studio-text-input"
                type="text"
                name="narrator"
                autoComplete="off"
                placeholder={t("Tùy chọn (vd: Studio AI)")}
                data-i18n-attrs="placeholder"
                disabled={busy}
              />
            </div>
          </div>

          <div className="omni-file-field m4b-cover-field">
            <div className="omni-file-head flex min-w-0 flex-wrap items-center justify-between">
              <div className="omni-file-label-group inline-flex min-w-0 flex-wrap items-center">
                <label className="field-label omni-file-label" htmlFor="m4b-cover-input" data-i18n="">
                  {t("Ảnh bìa")}
                </label>
                <span className="omni-field-badge" data-i18n="">
                  {t("Tùy chọn")}
                </span>
              </div>
              <button
                id="m4b-cover-clear-btn"
                className="omni-file-clear-btn"
                type="button"
                hidden={!hasSession || !m4b.hasCover}
                disabled={busy}
                aria-label={t("Bỏ chọn ảnh bìa")}
                data-i18n=""
                data-i18n-attrs="aria-label"
                {...bindStudioControlProps(workspaceEvents, "m4bCoverClearBtn")}
              >
                {t("Bỏ chọn")}
              </button>
            </div>
            <input
              id="m4b-cover-input"
              className="omni-file-input"
              type="file"
              name="cover"
              accept=".jpg,.jpeg,.png,image/jpeg,image/png"
              aria-describedby="m4b-cover-hint"
              disabled={busy}
              {...bindStudioControlProps(workspaceEvents, "m4bCoverInput")}
            />
            <p id="m4b-cover-hint" className="field-hint m-0" data-i18n="">
              {t("Tự dùng bìa EPUB nếu có; chọn ảnh để thay thế. JPEG hoặc PNG, tối đa 5 MiB.")}
            </p>
          </div>

          <div
            id="m4b-export-progress"
            className="omni-add-voice-progress"
            role="status"
            aria-live="polite"
            hidden={!hasSession || !busy}
          >
            <span className="omni-add-voice-progress-text" data-i18n="">
              {t("Đang tạo tệp M4B có mục lục chương…")}
            </span>
          </div>

          <div
            id="m4b-export-feedback"
            className="inline-feedback tone-error"
            role="alert"
            hidden={!hasSession || !errorText}
          >
            {hasSession ? errorText : ""}
          </div>
        </div>

        <footer className="modal-footer flex shrink-0 items-center justify-end gap-2">
          <sakuga-studio-button variant="secondary" sfx="none" disabled={busy || undefined}>
            <button
              id="m4b-export-cancel-btn"
              type="button"
              disabled={busy}
              data-i18n=""
              {...bindStudioControlProps(workspaceEvents, "m4bExportCancelBtn")}
            >
              {t("Hủy")}
            </button>
          </sakuga-studio-button>
          <sakuga-studio-button variant="primary" sfx="none" disabled={busy || undefined}>
            <button
              id="m4b-export-submit-btn"
              type="submit"
              disabled={busy}
              data-i18n={hasSession ? undefined : ""}
            >
              {busy ? t("Đang xuất M4B…") : t("Xuất M4B")}
            </button>
          </sakuga-studio-button>
        </footer>
      </form>
    </dialog>
  );
}
