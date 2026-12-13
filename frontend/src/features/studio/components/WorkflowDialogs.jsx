import React, { useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import {
  bindStudioControlProps,
  useVoiceAndOmniEvents,
  useWorkspaceAndOutputEvents,
} from "../StudioEvents.jsx";
import { DialogUncertainItemsList } from "./DialogStatus.jsx";
import { DialogVoiceCatalogOptions, DialogVoiceRoleInfo } from "../../voices/components/DialogVoice.jsx";
import {
  composeRefs,
  useWorkspaceSlice,
} from "../presentation/index.js";
import {
  SettingsInstallSlot,
  useFeedbackText,
  useSettingsPresentation,
  useSettingsSession,
  useSyncedControlChecked,
  useSyncedSelectOptions,
} from "../../settings/presentation/index.js";
import { useI18n, useLocalizedRootRef } from "../../../i18n/index.jsx";

export function VoiceAssignmentDialog() {
  const { t } = useI18n();
  const voiceEvents = useVoiceAndOmniEvents();
  const session = useSettingsSession();
  const vd = useSettingsPresentation((snap) => snap.voiceDialog);
  const errorText = useFeedbackText(vd.error);

  const hasSession = Boolean(session);
  const dialogProps = bindStudioControlProps(voiceEvents, "voiceDialog");
  const dialogRef = useLocalizedRootRef(dialogProps.ref);
  const optionsSig = useMemo(
    () =>
      Array.isArray(vd.selectOptions)
        ? vd.selectOptions.map((o) => `${o.value}\u0000${o.label}\u0000${o.disabled ? 1 : 0}`).join("\u0001")
        : "",
    [vd.selectOptions],
  );

  const selectSyncRef = useSyncedSelectOptions(
    optionsSig,
    vd.selectedVoiceId,
    Boolean(hasSession && vd.selectDisabled),
    hasSession ? vd.selectSyncSeq : 0,
  );
  const lockSyncRef = useSyncedControlChecked(
    vd.lockChecked,
    hasSession ? vd.lockSyncSeq : 0,
    { disabled: hasSession ? vd.lockDisabled : undefined },
  );

  const omniAddDisabled = Boolean(hasSession && vd.omniAddDisabled);
  const refreshDisabled = Boolean(hasSession && vd.refreshDisabled);
  const cancelDisabled = Boolean(hasSession && vd.cancelDisabled);
  const saveDisabled = Boolean(hasSession && vd.saveDisabled);

  return (
    <dialog
      id="voice-dialog"
      className="modal-dialog"
      aria-labelledby="voice-dialog-title"
      aria-describedby="voice-dialog-desc"
      {...dialogProps}
      ref={dialogRef}
    >
      <form
        id="voice-dialog-form"
        className="modal-form flex flex-col"
        {...bindStudioControlProps(voiceEvents, "voiceDialogForm")}
      >
        <header className="modal-header shrink-0">
          <h2
            id="voice-dialog-title"
            className="modal-title"
            data-i18n={hasSession ? undefined : ""}
          >
            {hasSession ? t(vd.title) : t("Gán giọng đọc")}
          </h2>
          <p
            id="voice-dialog-desc"
            className="modal-subtitle"
            data-i18n={hasSession ? undefined : ""}
          >
            {hasSession
              ? t(vd.desc)
              : t("Chọn giọng đọc cục bộ rồi bấm Lưu giọng để áp dụng, hoặc Hủy để đóng.")}
          </p>
        </header>
        <div className="modal-body flex min-h-0 flex-1 flex-col overflow-y-auto">
          <div id="voice-dialog-role-info" className="voice-dialog-role-info">
            {hasSession && vd.roleInfo ? <DialogVoiceRoleInfo {...vd.roleInfo} /> : null}
          </div>

          <SettingsInstallSlot slotKey="voiceDialog" id="voice-dialog-tts-install" />

          <div
            id="voice-dialog-omni-row"
            className="omni-voice-inline-bar"
            hidden={!hasSession || vd.omniRowHidden}
          >
            <span className="omni-voice-inline-copy" data-i18n="">
              {t("Thêm giọng OmniVoice cục bộ với 1–8 tệp Trung tính; Vui, Buồn, Giận là tùy chọn.")}
            </span>
            <sakuga-studio-button
              variant="secondary"
              size="sm"
              sfx="none"
              disabled={omniAddDisabled || undefined}
            >
              <button
                id="voice-dialog-omni-add-voice-btn"
                type="button"
                disabled={omniAddDisabled}
                data-i18n=""
                {...bindStudioControlProps(voiceEvents, "voiceDialogOmniAddVoiceBtn")}
              >
                {t("Thêm giọng")}
              </button>
            </sakuga-studio-button>
          </div>

          <div
            id="voice-dialog-choice-field"
            className="form-field flex min-w-0 flex-col"
            hidden={Boolean(hasSession && vd.choiceHidden)}
          >
            <div className="field-label-row flex flex-wrap items-center justify-between gap-2">
              <label className="field-label" htmlFor="voice-dialog-select" data-i18n="">
                {t("Giọng đọc từ danh mục cục bộ")}
              </label>
              <sakuga-studio-button
                variant="secondary"
                size="sm"
                sfx="none"
                disabled={refreshDisabled || undefined}
              >
                <button
                  id="voice-refresh-catalog-btn"
                  type="button"
                  disabled={refreshDisabled}
                  data-i18n=""
                  {...bindStudioControlProps(voiceEvents, "voiceRefreshCatalogBtn")}
                >
                  {t("Nạp lại danh mục")}
                </button>
              </sakuga-studio-button>
            </div>
            <sakuga-select
              id="voice-dialog-select"
              label={t("Chọn giọng đọc")}
              data-i18n-attrs="label"
              disabled={(hasSession && vd.selectDisabled) || undefined}
              ref={selectSyncRef}
            >
              {hasSession && vd.selectOptions.length > 0 ? (
                <DialogVoiceCatalogOptions options={vd.selectOptions} />
              ) : null}
            </sakuga-select>
            <span id="voice-dialog-impact" className="field-hint">
              {hasSession ? vd.impactText : ""}
            </span>
          </div>

          <div
            id="voice-dialog-lock-field"
            className="form-field flex min-w-0 flex-col"
            hidden={Boolean(hasSession && vd.lockHidden)}
          >
            <sakuga-toggle
              id="voice-dialog-lock"
              label={t("Giữ giọng này khi chạy lại bước Gán giọng")}
              data-i18n-attrs="label"
              hidden={Boolean(hasSession && vd.lockHidden)}
              disabled={(hasSession && vd.lockDisabled) || undefined}
              ref={lockSyncRef}
            ></sakuga-toggle>
          </div>

          <div
            id="voice-dialog-error"
            className="inline-feedback tone-error"
            role="alert"
            hidden={!hasSession || !errorText}
          >
            {hasSession ? errorText : ""}
          </div>
        </div>
        <footer
          className="modal-footer voice-dialog-footer flex shrink-0 items-center justify-end gap-2"
          data-i18n-targets="#voice-dialog-cancel-btn,#voice-dialog-save-btn"
        >
          <sakuga-button
            id="voice-dialog-cancel-btn"
            variant="secondary"
            disabled={cancelDisabled || undefined}
            {...bindStudioControlProps(voiceEvents, "voiceDialogCancelBtn")}
          >
            {t("Hủy")}
          </sakuga-button>
          <sakuga-button
            id="voice-dialog-save-btn"
            type="submit"
            hidden={Boolean(hasSession && vd.saveHidden)}
            disabled={saveDisabled || undefined}
          >
            {t("Lưu giọng")}
          </sakuga-button>
        </footer>
      </form>
    </dialog>
  );
}

export function RerunConfirmDialog() {
  const { t } = useI18n();
  const workspaceEvents = useWorkspaceAndOutputEvents();
  const session = useSettingsSession();
  const rerunConfirm = useWorkspaceSlice("rerunConfirm");
  const [mounted, setMounted] = useState(false);

  useEffect(() => {
    setMounted(true);
  }, []);

  const hasSession = Boolean(session);
  const dialogProps = bindStudioControlProps(workspaceEvents, "rerunConfirmDialog");
  const localizedRef = useLocalizedRootRef(dialogProps.ref);

  if (!mounted || typeof document === "undefined" || !document.body) {
    return null;
  }

  return createPortal(
    <dialog
      id="rerun-confirm-dialog"
      className="modal-dialog"
      aria-labelledby="rerun-confirm-title"
      aria-describedby="rerun-confirm-subtitle"
      {...dialogProps}
      ref={composeRefs(dialogProps.ref, localizedRef)}
    >
      <form method="dialog" className="modal-form flex flex-col">
        <header className="modal-header shrink-0">
          <h2 id="rerun-confirm-title" className="modal-title">
            {hasSession && rerunConfirm.title
              ? rerunConfirm.title
              : t("Xác nhận chạy lại toàn bộ")}
          </h2>
          <p id="rerun-confirm-subtitle" className="modal-subtitle">
            {hasSession ? rerunConfirm.subtitle : ""}
          </p>
        </header>
        <div className="modal-body flex min-h-0 flex-1 flex-col overflow-y-auto">
          <dl className="detail-list">
            <dt data-i18n="">{t("Dự án")}</dt>
            <dd id="rerun-confirm-project">{hasSession ? rerunConfirm.projectName : ""}</dd>
            <dt id="rerun-confirm-run-label" data-i18n="" hidden={!hasSession || !rerunConfirm.showRun}>
              {t("Phiên bản")}
            </dt>
            <dd id="rerun-confirm-run" className="mono-data" hidden={!hasSession || !rerunConfirm.showRun}>
              {hasSession && rerunConfirm.showRun ? rerunConfirm.runText : ""}
            </dd>
            <dt id="rerun-confirm-scope-label" data-i18n="" hidden={!hasSession || !rerunConfirm.showScope}>
              {t("Phạm vi")}
            </dt>
            <dd id="rerun-confirm-scope" hidden={!hasSession || !rerunConfirm.showScope}>
              {hasSession && rerunConfirm.showScope ? rerunConfirm.scopeText : ""}
            </dd>
            <dt id="rerun-confirm-edition-label" data-i18n="" hidden={!hasSession || !rerunConfirm.showEdition}>
              {t("Bản ngôn ngữ")}
            </dt>
            <dd id="rerun-confirm-edition" hidden={!hasSession || !rerunConfirm.showEdition}>
              {hasSession && rerunConfirm.showEdition ? rerunConfirm.editionText : ""}
            </dd>
            <dt data-i18n="">{t("Các bước sẽ chạy")}</dt>
            <dd id="rerun-confirm-steps" className="rerun-confirm-steps">
              {hasSession ? rerunConfirm.stepsText : ""}
            </dd>
            <dt data-i18n="">{t("Ảnh hưởng")}</dt>
            <dd id="rerun-confirm-effect" className="rerun-confirm-effect">
              {hasSession ? rerunConfirm.effectNotice : ""}
            </dd>
            <dt data-i18n="">{t("Chi phí")}</dt>
            <dd id="rerun-confirm-cost">{hasSession ? rerunConfirm.costNotice : ""}</dd>
          </dl>
        </div>
        <footer className="modal-footer flex shrink-0 items-center justify-end gap-2">
          <sakuga-studio-button variant="secondary" sfx="none">
            <button
              id="rerun-confirm-cancel-btn"
              type="button"
              data-i18n=""
              {...bindStudioControlProps(workspaceEvents, "rerunConfirmCancelBtn")}
            >
              {t("Hủy")}
            </button>
          </sakuga-studio-button>
          <sakuga-studio-button variant="primary" sfx="none">
            <button
              id="rerun-confirm-btn"
              type="button"
              {...bindStudioControlProps(workspaceEvents, "rerunConfirmBtn")}
            >
              {hasSession && rerunConfirm.confirmLabel
                ? rerunConfirm.confirmLabel
                : t("Xác nhận chạy lại toàn bộ")}
            </button>
          </sakuga-studio-button>
        </footer>
      </form>
    </dialog>,
    document.body,
  );
}

export function ConsentDialog() {
  const { t } = useI18n();
  const workspaceEvents = useWorkspaceAndOutputEvents();
  const session = useSettingsSession();
  const consent = useSettingsPresentation((snap) => snap.consentDialog);

  const hasSession = Boolean(session);
  const dialogProps = bindStudioControlProps(workspaceEvents, "consentDialog");
  const dialogRef = useLocalizedRootRef(dialogProps.ref);

  return (
    <>
      <dialog
        id="consent-dialog"
        className="modal-dialog"
        aria-labelledby="consent-title"
        {...dialogProps}
        ref={dialogRef}
      >
      <form method="dialog" className="modal-form flex flex-col">
        <header className="modal-header shrink-0">
          <h2 id="consent-title" className="modal-title" data-i18n="">
            {t("Xác nhận gửi nội dung tới máy chủ AI")}
          </h2>
        </header>
        <div className="modal-body flex min-h-0 flex-1 flex-col overflow-y-auto">
          <p id="consent-data-notice" className="modal-copy">
            {hasSession ? consent.dataNotice : ""}
          </p>
          <dl className="detail-list">
            <dt data-i18n="">{t("Dự án")}</dt>
            <dd id="consent-project-name">{hasSession ? consent.projectName : ""}</dd>
            <dt id="consent-run-label" data-i18n="" hidden={!hasSession || !consent.showRun}>
              {t("Phiên bản")}
            </dt>
            <dd id="consent-run" className="mono-data" hidden={!hasSession || !consent.showRun}>
              {hasSession && consent.showRun ? consent.runText : ""}
            </dd>
            <dt id="consent-scope-label" data-i18n="" hidden={!hasSession || !consent.showScope}>
              {t("Phạm vi")}
            </dt>
            <dd id="consent-scope" hidden={!hasSession || !consent.showScope}>
              {hasSession && consent.showScope ? consent.scopeText : ""}
            </dd>
            <dt id="consent-edition-label" data-i18n="" hidden={!hasSession || !consent.showEdition}>
              {t("Bản ngôn ngữ")}
            </dt>
            <dd id="consent-edition" hidden={!hasSession || !consent.showEdition}>
              {hasSession && consent.showEdition ? consent.editionText : ""}
            </dd>
            <dt id="consent-phase-label" data-i18n="" hidden={!hasSession || !consent.showPhase}>
              {t("Bước xử lý")}
            </dt>
            <dd id="consent-phase" hidden={!hasSession || !consent.showPhase}>
              {hasSession && consent.showPhase ? consent.phaseText : ""}
            </dd>
            <dt data-i18n="">{t("Máy chủ nhận")}</dt>
            <dd id="consent-endpoint" className="mono-data">
              {hasSession ? consent.endpoint : ""}
            </dd>
            <dt data-i18n="">{t("Mô hình")}</dt>
            <dd id="consent-model" className="mono-data">
              {hasSession ? consent.model : ""}
            </dd>
            <dt data-i18n="">{t("Chi phí")}</dt>
            <dd id="consent-cost-notice">{hasSession ? consent.costNotice : ""}</dd>
          </dl>
        </div>
        <footer className="modal-footer flex shrink-0 items-center justify-end gap-2">
          <sakuga-studio-button variant="secondary" sfx="none">
            <button
              id="consent-cancel-btn"
              type="button"
              data-i18n=""
              {...bindStudioControlProps(workspaceEvents, "consentCancelBtn")}
            >
              {t("Hủy")}
            </button>
          </sakuga-studio-button>
          <sakuga-studio-button variant="primary" sfx="none">
            <button
              id="consent-confirm-btn"
              type="button"
              data-i18n=""
              {...bindStudioControlProps(workspaceEvents, "consentConfirmBtn")}
            >
              {t("Cho phép gửi & bắt đầu")}
            </button>
          </sakuga-studio-button>
        </footer>
      </form>
    </dialog>
    <RerunConfirmDialog />
    </>
  );
}

export function UncertainRetryDialog() {
  const { t } = useI18n();
  const workspaceEvents = useWorkspaceAndOutputEvents();
  const session = useSettingsSession();
  const uncertain = useSettingsPresentation((snap) => snap.uncertainDialog);

  const hasSession = Boolean(session);
  const dialogProps = bindStudioControlProps(workspaceEvents, "uncertainDialog");
  const dialogRef = useLocalizedRootRef(dialogProps.ref);

  return (
    <dialog
      id="uncertain-dialog"
      className="modal-dialog"
      aria-labelledby="uncertain-title"
      {...dialogProps}
      ref={dialogRef}
    >
      <form method="dialog" className="modal-form flex flex-col">
        <header className="modal-header shrink-0">
          <h2 id="uncertain-title" className="modal-title" data-i18n="">
            {t("Xác nhận gửi lại yêu cầu chưa rõ kết quả")}
          </h2>
        </header>
        <div className="modal-body flex min-h-0 flex-1 flex-col overflow-y-auto">
          <p className="modal-copy" data-i18n="">
            {t("Yêu cầu AI trước đó bị gián đoạn sau khi gửi đi nên máy chủ có thể đã xử lý và tính phí. Ứng dụng không tự động gửi lại để tránh phát sinh chi phí ngoài ý muốn.")}
          </p>
          <p
            id="uncertain-target"
            className="modal-copy muted-copy"
            hidden={!hasSession || uncertain.targetHidden}
          >
            {hasSession ? uncertain.targetText : ""}
          </p>
          <ul
            id="uncertain-items-list"
            className="uncertain-items-list"
            hidden={!hasSession || uncertain.itemsHidden}
          >
            {hasSession && uncertain.items.length > 0 ? (
              <DialogUncertainItemsList items={uncertain.items} />
            ) : null}
          </ul>
          <p id="uncertain-reason" className="modal-copy muted-copy">
            {hasSession ? uncertain.reason : ""}
          </p>
        </div>
        <footer className="modal-footer flex shrink-0 items-center justify-end gap-2">
          <sakuga-studio-button variant="secondary" sfx="none">
            <button
              id="uncertain-cancel-btn"
              type="button"
              data-i18n=""
              {...bindStudioControlProps(workspaceEvents, "uncertainCancelBtn")}
            >
              {t("Để sau")}
            </button>
          </sakuga-studio-button>
          <sakuga-studio-button variant="primary" sfx="none">
            <button
              id="uncertain-confirm-btn"
              type="button"
              data-i18n=""
              {...bindStudioControlProps(workspaceEvents, "uncertainConfirmBtn")}
            >
              {t("Xác nhận gửi lại")}
            </button>
          </sakuga-studio-button>
        </footer>
      </form>
    </dialog>
  );
}

export function SingleVoiceDialog() {
  const { t } = useI18n();
  const workspaceEvents = useWorkspaceAndOutputEvents();
  const session = useSettingsSession();
  const sv = useSettingsPresentation((snap) => snap.singleVoiceDialog);
  const errorText = useFeedbackText(sv.error);

  const hasSession = Boolean(session);
  const busy = Boolean(hasSession && sv.busy);
  const dialogProps = bindStudioControlProps(workspaceEvents, "singleVoiceDialog");
  const dialogRef = useLocalizedRootRef(dialogProps.ref);

  return (
    <dialog
      id="single-voice-dialog"
      className="modal-dialog modal-compact"
      aria-labelledby="single-voice-title"
      aria-describedby="single-voice-desc"
      {...dialogProps}
      ref={dialogRef}
    >
      <form
        id="single-voice-form"
        className="modal-form flex flex-col"
        noValidate
        {...bindStudioControlProps(workspaceEvents, "singleVoiceForm")}
      >
        <header className="modal-header shrink-0">
          <h2 id="single-voice-title" className="modal-title" data-i18n="">
            {t("Dùng một giọng cho cả cuốn")}
          </h2>
        </header>
        <div className="modal-body flex min-h-0 flex-1 flex-col overflow-y-auto">
          <p
            id="single-voice-desc"
            className="modal-copy"
            data-i18n={hasSession ? undefined : ""}
          >
            {hasSession
              ? t(sv.desc)
              : t("Áp dụng giọng đã chọn cho tất cả vai trong bản ngôn ngữ hiện tại. Các giọng đã gán trước đó sẽ được thay thế sau khi bạn xác nhận.")}
          </p>
          <div className="delete-target-box">
            <span className="delete-target-label" data-i18n="">
              {t("Giọng sẽ áp dụng")}
            </span>
            <p id="single-voice-target-name" className="delete-target-name">
              {hasSession ? sv.targetName : ""}
            </p>
            <p
              id="single-voice-target-meta"
              className="delete-target-meta"
              hidden={!hasSession || sv.targetMetaHidden}
            >
              {hasSession && !sv.targetMetaHidden ? sv.targetMeta : ""}
            </p>
          </div>
          <div
            id="single-voice-error"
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
              id="single-voice-cancel-btn"
              type="button"
              disabled={busy}
              data-i18n=""
              {...bindStudioControlProps(workspaceEvents, "singleVoiceCancelBtn")}
            >
              {t("Hủy")}
            </button>
          </sakuga-studio-button>
          <sakuga-studio-button variant="primary" sfx="none" disabled={busy || undefined}>
            <button id="single-voice-confirm-btn" type="submit" disabled={busy} data-i18n="">
              {t("Xác nhận dùng một giọng")}
            </button>
          </sakuga-studio-button>
        </footer>
      </form>
    </dialog>
  );
}
