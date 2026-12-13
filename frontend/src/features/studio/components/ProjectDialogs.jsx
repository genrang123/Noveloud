import React, { useMemo, useState } from "react";
import { createNativeInteropRef } from "../events/shared.js";
import { UploadFileIcon } from "../../../shared/components/Icons.jsx";
import { bindStudioControlProps, useUploadAndProjectEvents } from "../StudioEvents.jsx";
import {
  composeRefs,
  useFeedbackText,
  useSettingsPresentation,
  useSettingsSession,
  useSyncedControlValue,
} from "../../settings/presentation/index.js";
import {
  useI18n,
  useLocalizedDefaultAttrs,
  useLocalizedDefaultText,
  useLocalizedRootRef,
} from "../../../i18n/index.jsx";

export function ProjectContextMenu() {
  const { t } = useI18n();
  const projectEvents = useUploadAndProjectEvents();
  const session = useSettingsSession();
  const menu = useSettingsPresentation((snap) => snap.projectContextMenu);

  const hasSession = Boolean(session);
  const projectIdAttr = hasSession && menu.projectId ? menu.projectId : undefined;
  const disabled = Boolean(hasSession && menu.disabled);
  const menuProps = bindStudioControlProps(projectEvents, "projectContextMenu");
  const menuRef = useLocalizedRootRef(menuProps.ref);

  return (
    <div
      id="project-context-menu"
      className="project-context-menu"
      role="menu"
      aria-label={hasSession ? t(menu.ariaLabel) : t("Tùy chọn dự án")}
      data-i18n-attrs={hasSession ? undefined : "aria-label"}
      data-project-id={projectIdAttr}
      hidden={!hasSession || !menu.open}
      {...menuProps}
      ref={menuRef}
    >
      <div
        id="project-context-menu-title"
        className="project-context-menu-title"
        aria-hidden="true"
        title={hasSession && menu.title ? menu.title : undefined}
      >
        {hasSession ? menu.title : ""}
      </div>
      <button
        id="project-context-rename-btn"
        className="project-context-menu-item"
        type="button"
        role="menuitem"
        disabled={disabled}
        data-project-id={projectIdAttr}
        data-i18n={hasSession ? undefined : ""}
        {...bindStudioControlProps(projectEvents, "projectContextRenameBtn")}
      >
        {hasSession ? t(menu.renameLabel) : t("Đổi tên")}
      </button>
      <button
        id="project-context-delete-btn"
        className="project-context-menu-item is-danger"
        type="button"
        role="menuitem"
        disabled={disabled}
        data-project-id={projectIdAttr}
        data-i18n={hasSession ? undefined : ""}
        {...bindStudioControlProps(projectEvents, "projectContextDeleteBtn")}
      >
        {hasSession ? t(menu.deleteLabel) : t("Xóa dự án")}
      </button>
      <p
        id="project-context-menu-busy-note"
        className="project-context-menu-note"
        data-i18n={hasSession ? undefined : ""}
        hidden={!hasSession || !menu.busyNoteVisible}
      >
        {hasSession ? t(menu.busyNoteText) : t("Dự án đang chạy tác vụ nền.")}
      </p>
    </div>
  );
}

export function ProjectRenameDialog() {
  const { t } = useI18n();
  const projectEvents = useUploadAndProjectEvents();
  const session = useSettingsSession();
  const rename = useSettingsPresentation((snap) => snap.projectRenameDialog);
  const errorText = useFeedbackText(rename.error);

  const hasSession = Boolean(session);
  const busy = Boolean(hasSession && rename.busy);
  const dialogProps = bindStudioControlProps(projectEvents, "projectRenameDialog");
  const dialogRef = useLocalizedRootRef(dialogProps.ref);
  const inputProps = bindStudioControlProps(projectEvents, "projectRenameInput");
  const inputSyncRef = useSyncedControlValue(
    rename.initialTitle,
    hasSession ? rename.inputSyncSeq : 0,
    { disabled: hasSession ? rename.busy : undefined },
  );

  return (
    <dialog
      id="project-rename-dialog"
      className="modal-dialog modal-compact"
      aria-labelledby="project-rename-title"
      {...dialogProps}
      ref={dialogRef}
    >
      <form
        id="project-rename-form"
        className="modal-form flex flex-col"
        noValidate
        {...bindStudioControlProps(projectEvents, "projectRenameForm")}
      >
        <header className="modal-header shrink-0">
          <h2 id="project-rename-title" className="modal-title" data-i18n="">
            {t("Đổi tên dự án")}
          </h2>
        </header>
        <div className="modal-body flex min-h-0 flex-1 flex-col overflow-y-auto">
          <div className="form-field flex min-w-0 flex-col">
            <sakuga-input
              id="project-rename-input"
              type="text"
              label={t("Tên dự án")}
              placeholder={t("Nhập tên dự án")}
              data-i18n-attrs="label,placeholder"
              autocomplete="off"
              required
              disabled={busy || undefined}
              {...inputProps}
              ref={composeRefs(inputProps.ref, inputSyncRef)}
            ></sakuga-input>
          </div>
          <div
            id="project-rename-error"
            className="inline-feedback tone-error"
            role="alert"
            hidden={!hasSession || !errorText}
          >
            {hasSession ? errorText : ""}
          </div>
        </div>
        <footer className="modal-footer flex shrink-0 items-center justify-end gap-2">
          <sakuga-action variant="secondary" size="sm">
            <button
              id="project-rename-cancel-btn"
              type="button"
              disabled={busy}
              data-i18n=""
              {...bindStudioControlProps(projectEvents, "projectRenameCancelBtn")}
            >
              {t("Hủy")}
            </button>
          </sakuga-action>
          <sakuga-action variant="primary" size="sm">
            <button id="project-rename-save-btn" type="submit" disabled={busy} data-i18n="">
              {t("Lưu tên")}
            </button>
          </sakuga-action>
        </footer>
      </form>
    </dialog>
  );
}

export function ProjectDeleteDialog() {
  const { t } = useI18n();
  const projectEvents = useUploadAndProjectEvents();
  const session = useSettingsSession();
  const del = useSettingsPresentation((snap) => snap.projectDeleteDialog);
  const errorText = useFeedbackText(del.error);

  const hasSession = Boolean(session);
  const busy = Boolean(hasSession && del.busy);
  const dialogProps = bindStudioControlProps(projectEvents, "projectDeleteDialog");
  const dialogRef = useLocalizedRootRef(dialogProps.ref);

  return (
    <dialog
      id="project-delete-dialog"
      className="modal-dialog modal-compact"
      aria-labelledby="project-delete-title"
      aria-describedby="project-delete-desc"
      {...dialogProps}
      ref={dialogRef}
    >
      <form
        id="project-delete-form"
        className="modal-form flex flex-col"
        noValidate
        {...bindStudioControlProps(projectEvents, "projectDeleteForm")}
      >
        <header className="modal-header shrink-0">
          <h2 id="project-delete-title" className="modal-title" data-i18n="">
            {t("Xóa dự án")}
          </h2>
        </header>
        <div className="modal-body flex min-h-0 flex-1 flex-col overflow-y-auto">
          <p id="project-delete-desc" className="modal-copy" data-i18n="">
            {t("Bạn có chắc muốn xóa vĩnh viễn dự án này khỏi thư viện cục bộ không? Toàn bộ các tập, bản dịch và tệp MP3 của dự án sẽ bị gỡ bỏ và không thể khôi phục.")}
          </p>
          <div className="delete-target-box">
            <span className="delete-target-label" data-i18n="">
              {t("Dự án sẽ bị xóa")}
            </span>
            <p id="project-delete-project-name" className="delete-target-name">
              {hasSession ? del.title : ""}
            </p>
          </div>
          <div
            id="project-delete-error"
            className="inline-feedback tone-error"
            role="alert"
            hidden={!hasSession || !errorText}
          >
            {hasSession ? errorText : ""}
          </div>
        </div>
        <footer className="modal-footer flex shrink-0 items-center justify-end gap-2">
          <sakuga-action variant="secondary" size="sm">
            <button
              id="project-delete-cancel-btn"
              type="button"
              disabled={busy}
              data-i18n=""
              {...bindStudioControlProps(projectEvents, "projectDeleteCancelBtn")}
            >
              {t("Hủy")}
            </button>
          </sakuga-action>
          <sakuga-action variant="secondary" size="sm" className="danger-action">
            <button
              id="project-delete-confirm-btn"
              className="danger-confirm-btn"
              type="submit"
              disabled={busy}
              data-i18n=""
            >
              {t("Xóa dự án")}
            </button>
          </sakuga-action>
        </footer>
      </form>
    </dialog>
  );
}

export function CreateProjectDialog() {
  const { t } = useI18n();
  const projectEvents = useUploadAndProjectEvents();
  const session = useSettingsSession();
  const createState = useSettingsPresentation((snap) => snap.createProjectDialog);
  const [dragOver, setDragOver] = useState(false);
  const dropzoneProps = useMemo(() => {
    if (!session) return {};
    const onClick = () => {
      if (!session.state.busyUpload && !session.state.importSubmitBusy && session.els.importFileInput) {
        session.els.importFileInput.value = "";
        session.els.importFileInput.click();
      }
    };
    const onKeyDown = (event) => {
      if (event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        onClick();
      }
    };
    const onDragOver = (event) => {
      event.preventDefault();
      setDragOver(true);
    };
    const onDragLeave = () => setDragOver(false);
    const onDrop = (event) => {
      event.preventDefault();
      setDragOver(false);
      const file = event.dataTransfer?.files[0];
      if (file) session.actions.startBookImportPreview(file);
    };
    const ref = createNativeInteropRef([
      { type: "click", handler: onClick }, { type: "keydown", handler: onKeyDown },
      { type: "dragover", handler: onDragOver }, { type: "dragleave", handler: onDragLeave },
      { type: "drop", handler: onDrop },
    ]);
    return { onClick, onKeyDown, onDragOver, onDragLeave, onDrop, ref };
  }, [session]);

  const hasSession = Boolean(session);
  const busyUpload = Boolean(hasSession && createState.busyUpload);
  const hasDynamicUploadHint = Boolean(hasSession && createState.uploadHint);
  const titleRef = useLocalizedDefaultText("Tạo dự án mới");
  const dropzoneRef = useLocalizedDefaultAttrs(
    { "aria-label": "Chọn hoặc thả tệp EPUB hoặc PDF" },
    dropzoneProps.ref,
  );
  const dialogProps = bindStudioControlProps(projectEvents, "createDialog");
  const dialogRef = useLocalizedRootRef(dialogProps.ref);

  return (
    <dialog
      id="create-dialog"
      className="modal-dialog"
      aria-labelledby="create-dialog-title"
      {...dialogProps}
      ref={dialogRef}
    >
      <form method="dialog" className="modal-form flex flex-col">
        <header className="modal-header shrink-0">
          <h2 id="create-dialog-title" className="modal-title" data-i18n="" ref={titleRef}>
            Tạo dự án mới
          </h2>
        </header>
        <div className="modal-body flex min-h-0 flex-1 flex-col overflow-y-auto">
          <p className="modal-copy" data-i18n="">
            {t("Chọn hoặc kéo thả tệp EPUB hoặc PDF có lớp văn bản vào thư viện cục bộ. Bước nhập chỉ đọc tệp trên máy và chưa gửi dữ liệu tới AI.")}
          </p>
          <div
            id="create-dropzone"
            className={dragOver ? "upload-dropzone is-dragover" : "upload-dropzone"}
            tabIndex={0}
            role="button"
            aria-label="Chọn hoặc thả tệp EPUB hoặc PDF"
            data-i18n-attrs="aria-label"
            {...dropzoneProps}
            ref={dropzoneRef}
          >
            <UploadFileIcon />
            <span className="upload-dropzone-title" data-i18n="">
              {t("Thả tệp EPUB hoặc PDF vào đây")}
            </span>
            <span
              id="create-upload-hint"
              className="upload-dropzone-sub"
              data-i18n={hasDynamicUploadHint ? undefined : ""}
            >
              {hasDynamicUploadHint
                ? createState.uploadHint
                : t("Hỗ trợ .epub và .pdf có lớp văn bản (tối đa 100 MB).")}
            </span>
          </div>
        </div>
        <footer className="modal-footer flex shrink-0 items-center justify-end gap-2">
          <sakuga-studio-button variant="secondary" sfx="none">
            <button
              id="create-dialog-cancel-btn"
              type="button"
              data-i18n=""
              {...bindStudioControlProps(projectEvents, "createDialogCancelBtn")}
            >
              {t("Đóng")}
            </button>
          </sakuga-studio-button>
          <sakuga-studio-button variant="primary" sfx="none" disabled={busyUpload || undefined}>
            <button
              id="create-choose-file-btn"
              type="button"
              disabled={busyUpload}
              data-i18n=""
              {...bindStudioControlProps(projectEvents, "createChooseFileBtn")}
            >
              {t("Chọn tệp…")}
            </button>
          </sakuga-studio-button>
        </footer>
      </form>
    </dialog>
  );
}
