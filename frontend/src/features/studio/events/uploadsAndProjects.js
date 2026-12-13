import {
  callAction,
  createNativeInteropRef,
  getSessionDoc,
  getSessionState,
  isComposingEvent,
  resolveEl,
  translate,
} from "./shared.js";

/**
 * Feature event bindings for file uploads, dropzone, project creation,
 * volume/run selection, project context menu, rename/delete dialogs,
 * rail scroll dismissal, and reader chapter inclusion toggle.
 */
export function createUploadAndProjectEventBindings(session) {
  const handleCreateProjectClick = (event) => {
    const state = getSessionState(session);
    if (state && (state.busyUpload || state.importSubmitBusy)) return;
    const opener = resolveEl(session, "createProjectBtn", "create-project-btn", event);
    const dialog = resolveEl(session, "createDialog", "create-dialog");
    callAction(session, "closeDrawers");
    callAction(session, "openModalWithReturnFocus", dialog, { opener });
  };

  const handleCreateChooseFileClick = () => {
    const state = getSessionState(session);
    const input = resolveEl(session, "importFileInput", "import-file-input");
    if (!input || (state && (state.busyUpload || state.importSubmitBusy))) return;
    input.value = "";
    if (typeof input.click === "function") input.click();
  };

  const handleCreateDialogCancelClick = () => {
    const dialog = resolveEl(session, "createDialog", "create-dialog");
    callAction(session, "closeModalAndRestoreFocus", dialog);
  };

  const handleCreateDialogCancel = () => {
    const dialog = resolveEl(session, "createDialog", "create-dialog");
    callAction(session, "restoreModalOpenerFocus", dialog);
  };

  const handleImportFileChange = (event) => {
    const input = resolveEl(session, "importFileInput", "import-file-input", event);
    const file = input && input.files && input.files[0];
    if (file) {
      callAction(session, "startBookImportPreview", file);
    }
  };

  const handleProjectImportDialogCancel = (event) => {
    callAction(session, "handleProjectImportDialogCancel", event);
  };

  const handleProjectImportSubmit = (event) => {
    callAction(session, "handleProjectImportSubmit", event);
  };

  const handleProjectImportChooseAnotherClick = () => {
    callAction(session, "handleImportChooseAnotherFile");
  };

  const handleProjectImportPreviewRetryClick = () => {
    callAction(session, "handleImportPreviewRetry");
  };

  const handleProjectImportSourceChange = (event) => {
    const sel = resolveEl(session, "projectImportSourceSelect", "project-import-source-select", event);
    callAction(session, "handleImportSourceLanguageChange", sel ? sel.value : undefined);
  };

  const handleProjectImportSourceCustomInput = (event) => {
    const inp = resolveEl(session, "projectImportSourceCustomInput", "project-import-source-custom-input", event);
    callAction(session, "handleImportSourceCustomInput", inp ? inp.value : undefined);
  };

  const handleProjectImportSourceCustomKeyDown = (event) => {
    if (event && event.key === "Enter" && isComposingEvent(event)) {
      if (typeof event.preventDefault === "function") event.preventDefault();
    }
  };

  const handleProjectImportAudioChange = (event) => {
    const sel = resolveEl(session, "projectImportAudioSelect", "project-import-audio-select", event);
    callAction(session, "handleImportAudioLanguageChange", sel ? sel.value : undefined);
  };

  const handleProjectImportCancelClick = () => {
    callAction(session, "closeProjectImportDialog", { restoreFocus: true });
  };

  const handleAppendVolumeClick = () => {
    callAction(session, "triggerAppendVolumePicker");
  };

  const handleAppendFileChange = (event) => {
    const state = getSessionState(session);
    const input = resolveEl(session, "appendFileInput", "append-file-input", event);
    const file = input && input.files && input.files[0];
    const targetPid = state
      ? (state.pendingAppendProjectId || (state.projectDetail ? state.projectDetail.id : state.selectedProjectId))
      : null;
    if (file && targetPid) {
      callAction(session, "uploadStoryFile", file, "append", targetPid);
    }
  };

  const handleVolumeSelectChange = (event) => {
    const state = getSessionState(session);
    if (!state || !state.selectedProjectId) return;
    const selectEl = resolveEl(session, "volumeSelect", "volume-select", event);
    const rawValue = selectEl ? selectEl.value : undefined;
    const nextVol = callAction(session, "parsePositiveVolumeId", rawValue);
    const detail = state.projectDetail;
    const vols = detail && detail.id === state.selectedProjectId && Array.isArray(detail.volumes)
      ? detail.volumes
      : [];
    const isKnownVolume = nextVol !== null && nextVol !== undefined && vols.some((v) => v && v.id === nextVol);
    if (!isKnownVolume) {
      if (detail && detail.id === state.selectedProjectId) {
        callAction(session, "renderVolumeAndChapters", detail);
      }
      return;
    }
    const promise = callAction(session, "loadProject", state.selectedProjectId, nextVol, { rememberScope: true });
    if (promise && typeof promise.catch === "function") {
      promise.catch((err) => {
        callAction(session, "showToast", err && err.message ? err.message : String(err), "error");
      });
    }
  };

  const handleRunSelectChange = async (event) => {
    const state = getSessionState(session);
    if (!state) return;
    const detail = state.projectDetail;
    const selectEl = resolveEl(session, "runSelect", "run-select", event);
    const nextRun = Number(selectEl ? selectEl.value : NaN);
    if (!detail || !Number.isInteger(nextRun) || nextRun <= 0) return;

    state.revealedChapterActionKey = "";
    state.chapterInclusionReqSeq += 1;
    state.chapterInclusionBusy = false;
    callAction(session, "setPhaseControlsInert", true);
    try {
      const runRes = await callAction(
        session,
        "apiRequest",
        `/api/projects/${encodeURIComponent(detail.id)}/runs/select`,
        {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ run_number: nextRun, volume_id: detail.selected_volume_id }),
        },
      );
      const rawNextVol = runRes && runRes.detail && runRes.detail.selected_volume_id !== undefined
        ? runRes.detail.selected_volume_id
        : detail.selected_volume_id;
      const parsedVol = callAction(session, "parsePositiveVolumeId", rawNextVol);
      const nextVol = parsedVol ?? undefined;
      const rememberScope = Boolean(
        nextVol !== undefined &&
        callAction(session, "loadRememberedVolume", detail.id) !== undefined &&
        nextVol !== detail.selected_volume_id,
      );
      await callAction(session, "loadProject", detail.id, nextVol, { silent: true, rememberScope });
      callAction(
        session,
        "showToast",
        translate(session, "Đã chuyển sang phiên bản #{run}.", { run: nextRun }),
        "success",
      );
    } catch (err) {
      state.scopeTransitioning = false;
      if (state.projectDetail) {
        callAction(session, "renderSelectedPhasePanel", state.projectDetail);
        callAction(session, "renderOutputPane", state.projectDetail);
      }
      callAction(session, "showToast", err && err.message ? err.message : String(err), "error");
    }
  };

  const projectTitleRef = (node) => {
    if (!node) return undefined;
    const cleanup = callAction(session, "bindProjectContextTriggers", node, () => {
      const state = getSessionState(session);
      if (!state || !state.projectDetail || !state.projectDetail.id) return null;
      return callAction(
        session,
        "resolveProjectContextTarget",
        state.projectDetail.id,
        state.projectDetail.title || state.projectDetail.id,
        node,
      );
    });
    return typeof cleanup === "function" ? cleanup : undefined;
  };

  const handleReaderChapterInclusionClick = (event) => {
    const btn = resolveEl(session, "readerChapterInclusionBtn", "reader-chapter-inclusion-btn", event);
    callAction(session, "handleChapterInclusionButtonClick", btn);
  };

  const handleProjectContextMenuKeyDown = (event) => {
    if (!event) return;
    const renameBtn = resolveEl(session, "projectContextRenameBtn", "project-context-rename-btn");
    const deleteBtn = resolveEl(session, "projectContextDeleteBtn", "project-context-delete-btn");
    const items = [renameBtn, deleteBtn].filter(Boolean);

    if (event.key === "Escape") {
      if (typeof event.preventDefault === "function") event.preventDefault();
      if (typeof event.stopPropagation === "function") event.stopPropagation();
      callAction(session, "closeProjectContextMenu", { restoreFocus: true });
      return;
    }
    if (event.key === "Tab") {
      callAction(session, "closeProjectContextMenu", { restoreFocus: false });
      return;
    }
    if (event.key === "ArrowDown" || event.key === "ArrowUp" || event.key === "Home" || event.key === "End") {
      const enabled = items.filter((item) => !item.disabled);
      if (enabled.length === 0) return;
      if (typeof event.preventDefault === "function") event.preventDefault();
      const doc = getSessionDoc(session);
      const curIdx = enabled.indexOf(doc ? doc.activeElement : null);
      let nextIdx = 0;
      if (event.key === "ArrowDown") nextIdx = curIdx < 0 ? 0 : (curIdx + 1) % enabled.length;
      else if (event.key === "ArrowUp") nextIdx = curIdx < 0 ? enabled.length - 1 : (curIdx - 1 + enabled.length) % enabled.length;
      else if (event.key === "Home") nextIdx = 0;
      else if (event.key === "End") nextIdx = enabled.length - 1;
      callAction(session, "safeFocus", enabled[nextIdx]);
    }
  };

  const handleProjectContextRenameClick = () => {
    const state = getSessionState(session);
    const target = state ? state.contextMenuTarget : null;
    callAction(session, "closeProjectContextMenu", { restoreFocus: false });
    if (target && target.id) {
      callAction(session, "openProjectRenameDialog", target, target.opener);
    }
  };

  const handleProjectContextDeleteClick = () => {
    const state = getSessionState(session);
    const target = state ? state.contextMenuTarget : null;
    callAction(session, "closeProjectContextMenu", { restoreFocus: false });
    if (target && target.id) {
      callAction(session, "openProjectDeleteDialog", target, target.opener);
    }
  };

  const handleProjectRenameSubmit = (event) => {
    callAction(session, "handleProjectRenameSubmit", event);
  };

  const handleProjectRenameInputKeyDown = (event) => {
    if (event && event.key === "Enter" && !isComposingEvent(event)) {
      if (typeof event.preventDefault === "function") event.preventDefault();
      callAction(session, "handleProjectRenameSubmit", event);
    }
  };

  const handleProjectRenameCancelClick = () => {
    const state = getSessionState(session);
    if (state && state.renameBusy) return;
    if (state) state.pendingRenameProject = null;
    const dialog = resolveEl(session, "projectRenameDialog", "project-rename-dialog");
    callAction(session, "closeModalAndRestoreFocus", dialog);
  };

  const handleProjectRenameDialogCancel = (event) => {
    const state = getSessionState(session);
    if (state && state.renameBusy) {
      if (event && typeof event.preventDefault === "function") event.preventDefault();
      return;
    }
    if (state) state.pendingRenameProject = null;
    const dialog = resolveEl(session, "projectRenameDialog", "project-rename-dialog");
    callAction(session, "restoreModalOpenerFocus", dialog);
  };

  const handleProjectDeleteSubmit = (event) => {
    callAction(session, "handleProjectDeleteSubmit", event);
  };

  const handleProjectDeleteCancelClick = () => {
    const state = getSessionState(session);
    if (state && state.deleteBusy) return;
    if (state) state.pendingDeleteProject = null;
    const dialog = resolveEl(session, "projectDeleteDialog", "project-delete-dialog");
    callAction(session, "closeModalAndRestoreFocus", dialog);
  };

  const handleProjectDeleteDialogCancel = (event) => {
    const state = getSessionState(session);
    if (state && state.deleteBusy) {
      if (event && typeof event.preventDefault === "function") event.preventDefault();
      return;
    }
    if (state) state.pendingDeleteProject = null;
    const dialog = resolveEl(session, "projectDeleteDialog", "project-delete-dialog");
    callAction(session, "restoreModalOpenerFocus", dialog);
  };

  const handleRailScroll = () => {
    callAction(session, "closeProjectContextMenu", { restoreFocus: false });
  };

  return {
    createProjectBtn: {
      onClick: handleCreateProjectClick,
      ref: createNativeInteropRef([{ type: "click", handler: handleCreateProjectClick }]),
    },
    createChooseFileBtn: {
      onClick: handleCreateChooseFileClick,
      ref: createNativeInteropRef([{ type: "click", handler: handleCreateChooseFileClick }]),
    },
    createDialogCancelBtn: {
      onClick: handleCreateDialogCancelClick,
      ref: createNativeInteropRef([{ type: "click", handler: handleCreateDialogCancelClick }]),
    },
    createDialog: {
      onCancel: handleCreateDialogCancel,
    },
    importFileInput: {
      onChange: handleImportFileChange,
      ref: createNativeInteropRef([{ type: "change", handler: handleImportFileChange }]),
    },
    projectImportDialog: {
      onCancel: handleProjectImportDialogCancel,
    },
    projectImportForm: {
      onSubmit: handleProjectImportSubmit,
      ref: createNativeInteropRef([{ type: "submit", handler: handleProjectImportSubmit }]),
    },
    projectImportChooseAnotherBtn: {
      onClick: handleProjectImportChooseAnotherClick,
      ref: createNativeInteropRef([{ type: "click", handler: handleProjectImportChooseAnotherClick }]),
    },
    projectImportPreviewRetryBtn: {
      onClick: handleProjectImportPreviewRetryClick,
      ref: createNativeInteropRef([{ type: "click", handler: handleProjectImportPreviewRetryClick }]),
    },
    projectImportSourceSelect: {
      onChange: handleProjectImportSourceChange,
      ref: createNativeInteropRef([{ type: "change", handler: handleProjectImportSourceChange }]),
    },
    projectImportSourceCustomInput: {
      onInput: handleProjectImportSourceCustomInput,
      onKeyDown: handleProjectImportSourceCustomKeyDown,
      ref: createNativeInteropRef([
        { type: "input", handler: handleProjectImportSourceCustomInput },
        { type: "keydown", handler: handleProjectImportSourceCustomKeyDown },
      ]),
    },
    projectImportAudioSelect: {
      onChange: handleProjectImportAudioChange,
      ref: createNativeInteropRef([{ type: "change", handler: handleProjectImportAudioChange }]),
    },
    projectImportCancelBtn: {
      onClick: handleProjectImportCancelClick,
      ref: createNativeInteropRef([{ type: "click", handler: handleProjectImportCancelClick }]),
    },
    appendVolumeBtn: {
      onClick: handleAppendVolumeClick,
      ref: createNativeInteropRef([{ type: "click", handler: handleAppendVolumeClick }]),
    },
    appendFileInput: {
      onChange: handleAppendFileChange,
      ref: createNativeInteropRef([{ type: "change", handler: handleAppendFileChange }]),
    },
    volumeSelect: {
      onChange: handleVolumeSelectChange,
      ref: createNativeInteropRef([{ type: "change", handler: handleVolumeSelectChange }]),
    },
    runSelect: {
      onChange: handleRunSelectChange,
      ref: createNativeInteropRef([{ type: "change", handler: handleRunSelectChange }]),
    },
    projectTitle: {
      ref: projectTitleRef,
    },
    readerChapterInclusionBtn: {
      onClick: handleReaderChapterInclusionClick,
      ref: createNativeInteropRef([{ type: "click", handler: handleReaderChapterInclusionClick }]),
    },
    projectContextMenu: {
      onKeyDown: handleProjectContextMenuKeyDown,
      ref: createNativeInteropRef([{ type: "keydown", handler: handleProjectContextMenuKeyDown }]),
    },
    projectContextRenameBtn: {
      onClick: handleProjectContextRenameClick,
      ref: createNativeInteropRef([{ type: "click", handler: handleProjectContextRenameClick }]),
    },
    projectContextDeleteBtn: {
      onClick: handleProjectContextDeleteClick,
      ref: createNativeInteropRef([{ type: "click", handler: handleProjectContextDeleteClick }]),
    },
    projectRenameForm: {
      onSubmit: handleProjectRenameSubmit,
      ref: createNativeInteropRef([{ type: "submit", handler: handleProjectRenameSubmit }]),
    },
    projectRenameInput: {
      onKeyDown: handleProjectRenameInputKeyDown,
      ref: createNativeInteropRef([{ type: "keydown", handler: handleProjectRenameInputKeyDown }]),
    },
    projectRenameCancelBtn: {
      onClick: handleProjectRenameCancelClick,
      ref: createNativeInteropRef([{ type: "click", handler: handleProjectRenameCancelClick }]),
    },
    projectRenameDialog: {
      onCancel: handleProjectRenameDialogCancel,
    },
    projectDeleteForm: {
      onSubmit: handleProjectDeleteSubmit,
      ref: createNativeInteropRef([{ type: "submit", handler: handleProjectDeleteSubmit }]),
    },
    projectDeleteCancelBtn: {
      onClick: handleProjectDeleteCancelClick,
      ref: createNativeInteropRef([{ type: "click", handler: handleProjectDeleteCancelClick }]),
    },
    projectDeleteDialog: {
      onCancel: handleProjectDeleteDialogCancel,
    },
    projectRail: {
      onScroll: handleRailScroll,
    },
    railProjectsScroll: {
      onScroll: handleRailScroll,
    },
  };
}
