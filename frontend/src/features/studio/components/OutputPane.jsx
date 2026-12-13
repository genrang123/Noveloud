import React, { useRef } from "react";
import { requestFailureLabel, requestTiming } from "../../requestIssues.js";
import { FolderIcon } from "../../../shared/components/Icons.jsx";
import {
  bindStudioControlProps,
  useVoiceAndOmniEvents,
  useWorkspaceAndOutputEvents,
} from "../StudioEvents.jsx";
import { WorkspaceSelectOptions } from "./Workspace.jsx";
import {
  WorkspaceJobLogsList,
  WorkspaceJobStatusActions,
  WorkspaceSidebarVoicesList,
} from "./WorkspaceSidebar.jsx";
import {
  composeRefs,
  useInertSync,
  useSakugaButtonSync,
  useSakugaSelectSync,
  useSakugaToggleSync,
  useWorkspaceSlice,
} from "../presentation/index.js";
import { SettingsInstallSlot } from "../../settings/presentation/index.js";
import {
  useI18n,
  useLocalizedDefaultAttrs,
  useLocalizedDefaultText,
  useLocalizedRootRef,
} from "../../../i18n/index.jsx";

function RerunAllIcon() {
  return (
    <svg
      viewBox="0 0 24 24"
      width="13"
      height="13"
      className="output-rerun-icon"
      aria-hidden="true"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d="M21 12a9 9 0 1 1-2.64-6.36L21 8" />
      <path d="M21 3v5h-5" />
    </svg>
  );
}

function RequestIssues({ issues }) {
  const { t, number } = useI18n();
  if (!issues?.length) return null;
  return (
    <ul className="job-request-issues" aria-label={t("Chi tiết lỗi AI")}>
      {issues.map((issue, index) => {
        const target = [
          issue.volume_id && t("Tập {id}", { id: issue.volume_id }),
          issue.chapter_title || (issue.chapter && t("Chương {id}", { id: issue.chapter })),
          issue.batch_index && (issue.batch_count
            ? t("Nhóm {index}/{total}", { index: issue.batch_index, total: issue.batch_count })
            : t("Nhóm {index}", { index: issue.batch_index })),
        ].filter(Boolean).join(" · ");
        const timing = requestTiming(issue, t, number);
        return (
          <li key={index}>
            {target && <strong dir="auto">{target}</strong>}
            <span>{requestFailureLabel(issue, t)}</span>
            {timing && <span className="job-request-timing">{timing}</span>}
          </li>
        );
      })}
    </ul>
  );
}

export function OutputPane() {
  const { t } = useI18n();
  const workspaceEvents = useWorkspaceAndOutputEvents();
  const voiceEvents = useVoiceAndOmniEvents();

  const output = useWorkspaceSlice("output");
  const jobStatus = useWorkspaceSlice("jobStatus");
  const sidebarVoices = useWorkspaceSlice("sidebarVoices");
  const drawers = useWorkspaceSlice("drawers");

  const outputPaneRef = useRef(null);
  const localizedOutputPaneRef = useLocalizedRootRef(outputPaneRef);
  const primaryBtnRef = useRef(null);
  const autoToggleRef = useRef(null);
  const editionEngineRef = useRef(null);

  useInertSync(outputPaneRef, drawers.outputInert);
  useSakugaButtonSync(primaryBtnRef, output.primary.disabled);
  useSakugaToggleSync(autoToggleRef, output.phaseAutoChecked);
  useSakugaSelectSync(editionEngineRef, {
    value: sidebarVoices.editionEngineValue,
    disabled: sidebarVoices.editionEngineDisabled,
    options: sidebarVoices.editionEngineOptions,
  });

  const { ref: primaryBtnEventRef, ...primaryBtnEventProps } = bindStudioControlProps(
    workspaceEvents,
    "primaryActionBtn",
  );
  const { ref: autoToggleEventRef, ...autoToggleEventProps } = bindStudioControlProps(
    workspaceEvents,
    "phaseAutoToggle",
  );
  const { ref: editionEngineEventRef, ...editionEngineEventProps } = bindStudioControlProps(
    workspaceEvents,
    "editionTtsEngineSelect",
  );
  const openAudioFolderProps = bindStudioControlProps(workspaceEvents, "openAudioFolderBtn");

  const primary = output.primary;
  const rerunAll = output.rerunAll || {};
  const folder = output.audioFolder;
  const merged = output.merged;
  const mergedDlDs = merged.downloadDataset || {};
  const mergedM4bDs = merged.m4bDataset || {};
  const mergedPlayDs = merged.playDataset || {};
  const prev = output.previousExport;
  const prevDlDs = prev.downloadDataset || {};

  const primaryActionLabelRef = useLocalizedDefaultText("Bắt đầu");
  const voicesHeadingRef = useLocalizedDefaultText("Giọng đọc");
  const isDefaultFolderAttrs =
    folder.ariaLabel === "Mở thư mục MP3 cục bộ (chưa chọn dự án)" &&
    folder.title === "Chọn dự án có tệp MP3 để mở thư mục cục bộ.";
  const openAudioFolderRef = useLocalizedDefaultAttrs(
    {
      "aria-label": "Mở thư mục MP3 cục bộ (chưa chọn dự án)",
      title: "Chọn dự án có tệp MP3 để mở thư mục cục bộ.",
    },
    openAudioFolderProps.ref,
  );

  return (
    <aside
      id="output-pane"
      ref={localizedOutputPaneRef}
      className={
        drawers.outputOpen
          ? "output-pane flex min-w-0 flex-col is-drawer-open"
          : "output-pane flex min-w-0 flex-col"
      }
      role={drawers.outputOpen ? "dialog" : undefined}
      aria-modal={drawers.outputOpen ? "true" : undefined}
      tabIndex={drawers.outputOpen ? -1 : undefined}
      aria-hidden={drawers.outputInert ? "true" : undefined}
      aria-label={t("Xuất sách nói và giọng đọc")}
      data-i18n-attrs="aria-label"
    >
      <div className="output-actions flex shrink-0 flex-col">
        <div id="primary-action-sk" className="output-primary-action-wrap full-width-sk">
          <div className="output-primary-controls flex w-full min-w-0 flex-wrap items-center gap-2">
            <sakuga-button
              id="primary-action-btn"
              ref={composeRefs(primaryBtnRef, primaryBtnEventRef)}
              className={
                primary.pauseMode ? "output-sakuga-btn is-pause-mode" : "output-sakuga-btn"
              }
              data-i18n-targets="#primary-action-label"
              title={primary.title}
              aria-describedby={primary.ariaDescribedBy}
              disabled={primary.disabled}
              {...primaryBtnEventProps}
            >
              <span id="primary-action-label" ref={primaryActionLabelRef}>
                {primary.label}
              </span>
            </sakuga-button>
            <div className="output-secondary-controls inline-flex max-w-full shrink-0 items-center">
              <sakuga-toggle
                id="phase-auto-toggle"
                ref={composeRefs(autoToggleRef, autoToggleEventRef)}
                className="output-auto-toggle"
                label={t("Tự động")}
                title={t("Bật để chạy liên tục qua 5 bước, tắt để chạy từng bước một")}
                data-i18n-attrs="label,title"
                checked={output.phaseAutoChecked}
                {...autoToggleEventProps}
              ></sakuga-toggle>
              <sakuga-action variant="icon" className="output-folder-action">
                <button
                  id="open-audio-folder-btn"
                  className="output-folder-btn"
                  type="button"
                  aria-label={isDefaultFolderAttrs ? folder.ariaLabel : t(folder.ariaLabel)}
                  title={isDefaultFolderAttrs ? folder.title : t(folder.title)}
                  data-i18n-attrs="aria-label,title"
                  disabled={folder.disabled}
                  {...openAudioFolderProps}
                  ref={openAudioFolderRef}
                >
                  <FolderIcon />
                </button>
              </sakuga-action>
            </div>
          </div>
        </div>

        {rerunAll.visible ? (
          <div id="output-rerun-actions" className="output-rerun-actions">
            <sakuga-action
              id="rerun-all-action"
              variant="ghost"
              size="sm"
              className="output-rerun-action"
            >
              <button
                id="rerun-all-btn"
                type="button"
                className="output-rerun-btn"
                data-action-kind="rerun-all"
                disabled={Boolean(rerunAll.disabled)}
                aria-label={rerunAll.ariaLabel || t("Chạy lại toàn bộ")}
                title={rerunAll.title}
                {...bindStudioControlProps(workspaceEvents, "rerunAllBtn")}
              >
                <RerunAllIcon />
                <span>{rerunAll.label || t("Chạy lại toàn bộ")}</span>
              </button>
            </sakuga-action>
          </div>
        ) : null}

        <div
          id="output-merged-actions"
          className="output-merged-actions"
          hidden={merged.containerHidden}
        >
          <sakuga-action
            id="download-merged-action"
            variant="ghost"
            size="sm"
            className="output-merged-action"
            hidden={merged.downloadHidden}
          >
            <a
              id="download-merged-link"
              className="output-merged-link output-merged-download"
              href={merged.downloadHref}
              download={merged.downloadAttr}
              aria-label={merged.downloadAriaLabel}
              title={merged.downloadTitle}
              data-merged-scope={mergedDlDs.mergedScope}
              data-audio-revision={mergedDlDs.audioRevision}
              data-edition-language={mergedDlDs.editionLanguage}
              data-i18n=""
              hidden={merged.downloadHidden}
              {...bindStudioControlProps(workspaceEvents, "downloadMergedLink")}
            >
              {t(merged.downloadText)}
            </a>
          </sakuga-action>
          <sakuga-action
            id="export-m4b-action"
            variant="ghost"
            size="sm"
            className="output-merged-action"
            hidden={merged.m4bHidden}
          >
            <button
              id="export-m4b-btn"
              className="output-merged-link output-m4b-btn"
              type="button"
              aria-label={merged.m4bAriaLabel}
              title={merged.m4bTitle}
              disabled={merged.m4bDisabled || undefined}
              data-merged-scope={mergedM4bDs.mergedScope}
              data-audio-revision={mergedM4bDs.audioRevision}
              data-edition-language={mergedM4bDs.editionLanguage}
              data-i18n=""
              hidden={merged.m4bHidden}
              {...bindStudioControlProps(workspaceEvents, "exportM4bBtn")}
            >
              {t(merged.m4bText)}
            </button>
          </sakuga-action>
          <sakuga-action
            id="play-merged-action"
            variant="ghost"
            size="sm"
            className="output-merged-action"
            hidden={merged.playHidden}
          >
            <button
              id="play-merged-btn"
              className="output-merged-link"
              type="button"
              data-merged-scope={mergedPlayDs.mergedScope}
              data-audio-revision={mergedPlayDs.audioRevision}
              data-edition-language={mergedPlayDs.editionLanguage}
              data-i18n=""
              hidden={merged.playHidden}
              {...bindStudioControlProps(workspaceEvents, "playMergedBtn")}
            >
              {t(merged.playText)}
            </button>
          </sakuga-action>
        </div>

        <div
          id="output-previous-export"
          className="output-previous-export"
          role="region"
          aria-label={t("Bản xuất trước")}
          data-i18n-attrs="aria-label"
          hidden={prev.hidden}
        >
          <div className="previous-export-head flex flex-wrap items-center justify-between">
            <span id="previous-export-badge" className="previous-export-badge" data-i18n="">
              {t(prev.badgeText)}
            </span>
            <span
              id="previous-export-rebuild-note"
              className="previous-export-rebuild-note"
              data-i18n=""
              hidden={prev.rebuildNoteHidden}
            >
              {t(prev.rebuildNoteText)}
            </span>
          </div>
          <p
            id="previous-export-caption"
            className="previous-export-caption"
            hidden={prev.captionHidden}
          >
            {prev.captionText}
          </p>
          <div className="previous-export-actions">
            <sakuga-action
              id="play-previous-export-action"
              variant="ghost"
              size="sm"
              className="output-merged-action"
              hidden={prev.playHidden}
            >
              <button
                id="play-previous-export-btn"
                className="output-merged-link"
                type="button"
                data-i18n=""
                hidden={prev.playHidden}
                {...bindStudioControlProps(workspaceEvents, "playPreviousExportBtn")}
              >
                {t(prev.playText)}
              </button>
            </sakuga-action>
            <sakuga-action
              id="download-previous-export-action"
              variant="ghost"
              size="sm"
              className="output-merged-action"
              hidden={prev.downloadHidden}
            >
              <a
                id="download-previous-export-link"
                className="output-merged-link output-merged-download"
                href={prev.downloadHref}
                download={prev.downloadAttr}
                aria-label={prev.downloadAriaLabel}
                title={prev.downloadTitle}
                data-edition-language={prevDlDs.editionLanguage}
                data-previous-export={prevDlDs.previousExport}
                data-i18n=""
                hidden={prev.downloadHidden}
                {...bindStudioControlProps(workspaceEvents, "downloadPreviousExportLink")}
              >
                {t(prev.downloadText)}
              </a>
            </sakuga-action>
          </div>
        </div>
      </div>

      <div id="job-status-box" className={jobStatus.className} hidden={jobStatus.hidden}>
        <div className="job-status-head">
          <span id="job-status-text" className="job-status-text">
            {jobStatus.text}
          </span>
        </div>
        <RequestIssues issues={jobStatus.issues} />
        <div
          id="job-status-actions"
          className="job-status-actions"
          hidden={jobStatus.actionsHidden}
        >
          {jobStatus.actions.length > 0 ? (
            <WorkspaceJobStatusActions actions={jobStatus.actions} />
          ) : null}
        </div>
        <details id="job-logs-details" className="job-logs-details" hidden={jobStatus.logsHidden}>
          <summary data-i18n="">{t("Nhật ký chạy nền")}</summary>
          <ul id="job-logs-list" className="job-logs-list">
            {jobStatus.logs.length > 0 ? (
              <WorkspaceJobLogsList logs={jobStatus.logs} />
            ) : null}
          </ul>
        </details>
      </div>

      <div className="voices-section min-h-0 flex-1 overflow-y-auto">
        <div className="voices-header-row flex flex-wrap items-center justify-between gap-2">
          <h2 id="voices-heading" ref={voicesHeadingRef} className="voices-heading" data-i18n="">
            {sidebarVoices.headingText}
          </h2>
          <sakuga-action
            id="sidebar-omni-add-voice-wrap"
            variant="secondary"
            size="xs"
            className="voices-header-action"
            hidden={sidebarVoices.omniAddWrapHidden}
          >
            <button
              id="sidebar-omni-add-voice-btn"
              type="button"
              data-i18n=""
              disabled={sidebarVoices.omniAddBtnDisabled || undefined}
              {...bindStudioControlProps(voiceEvents, "sidebarOmniAddVoiceBtn")}
            >
              {t("Thêm giọng")}
            </button>
          </sakuga-action>
        </div>
        <div
          id="sidebar-edition-engine-row"
          className="sidebar-edition-engine-row"
          hidden={sidebarVoices.editionEngineRowHidden}
        >
          <label
            className="sidebar-edition-engine-label"
            htmlFor="edition-tts-engine-select"
            data-i18n=""
          >
            {t("Bộ đọc bản này")}
          </label>
          <select
            id="edition-tts-engine-select"
            ref={composeRefs(editionEngineRef, editionEngineEventRef)}
            className="edition-engine-select"
            aria-label={t("Bộ đọc cho bản ngôn ngữ hiện tại")}
            data-i18n-attrs="aria-label"
            disabled={sidebarVoices.editionEngineDisabled || undefined}
            {...editionEngineEventProps}
          >
            {sidebarVoices.editionEngineOptions.length > 0 ? (
              <WorkspaceSelectOptions options={sidebarVoices.editionEngineOptions} />
            ) : null}
          </select>
        </div>
        <SettingsInstallSlot
          slotKey="sidebar"
          id="sidebar-tts-install"
          className="tts-install-slot is-compact"
          ariaLabel="Cài mô hình giọng đọc"
        />
        <div
          id="voices-empty"
          className="pane-empty-note"
          data-i18n=""
          hidden={sidebarVoices.voicesEmptyHidden}
        >
          {t(sidebarVoices.voicesEmptyText)}
        </div>
        <ul id="voice-list" className="voice-list">
          {sidebarVoices.rows.length > 0 ? (
            <WorkspaceSidebarVoicesList
              rows={sidebarVoices.rows}
              onOpenVoiceDialog={sidebarVoices.onOpenVoiceDialog}
            />
          ) : null}
        </ul>
      </div>
    </aside>
  );
}
