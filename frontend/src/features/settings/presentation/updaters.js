import { EMPTY_FEEDBACK, createFeedbackDescriptor } from "./feedback.js";
import { getSettingsPresentationModel } from "./model.js";

function resolveModel(sessionOrModel) {
  if (!sessionOrModel || typeof sessionOrModel !== "object") return null;
  if (typeof sessionOrModel.patchSection === "function") return sessionOrModel;
  return getSettingsPresentationModel(sessionOrModel);
}

/**
 * Route an inline feedback call targeting one of the Settings feedback elements
 * into the declarative React presentation model. Returns `true` when handled
 * by the React model (so callers do not perform imperative DOM writes).
 */
export function routeInlineFeedbackToModel(
  sessionOrModel,
  els,
  targetEl,
  message = "",
  tone = "info",
  { i18nKey = "", i18nParams = null, role = "" } = {},
) {
  const model = resolveModel(sessionOrModel);
  if (!model || !targetEl) return false;
  const id = typeof targetEl.id === "string" ? targetEl.id : "";
  const descriptor = createFeedbackDescriptor(message, tone, { i18nKey, i18nParams, role });

  if (targetEl === (els && els.settingsProbeAiResult) || id === "settings-probe-ai-result") {
    model.patchSection("ai", { probeFeedback: descriptor });
    return true;
  }
  if (targetEl === (els && els.settingsDetectBundleResult) || id === "settings-detect-bundle-result") {
    model.patchSection("tts", { detectBundleFeedback: descriptor });
    return true;
  }
  if (targetEl === (els && els.settingsProbeTtsResult) || id === "settings-probe-tts-result") {
    model.patchSection("tts", { probeTtsFeedback: descriptor });
    return true;
  }
  if (targetEl === (els && els.settingsProbeFfmpegResult) || id === "settings-probe-ffmpeg-result") {
    model.patchSection("tts", { probeFfmpegFeedback: descriptor });
    return true;
  }
  if (targetEl === (els && els.settingsOmniVoicesFeedback) || id === "settings-omni-voices-feedback") {
    model.patchSection("tts", { omniVoicesFeedback: descriptor });
    return true;
  }
  if (targetEl === (els && els.settingsVoicePreviewFeedback) || id === "settings-voice-preview-feedback") {
    model.patchSection("voicePreview", {
      feedback: descriptor,
      feedbackRole: role || (descriptor.tone === "error" ? "alert" : "status"),
    });
    return true;
  }
  if (targetEl === (els && els.voiceDialogError) || id === "voice-dialog-error") {
    model.patchSection("voiceDialog", { error: descriptor });
    return true;
  }
  if (targetEl === (els && els.singleVoiceError) || id === "single-voice-error") {
    model.patchSection("singleVoiceDialog", { error: descriptor });
    return true;
  }
  if (targetEl === (els && els.projectRenameError) || id === "project-rename-error") {
    model.patchSection("projectRenameDialog", { error: descriptor });
    return true;
  }
  if (targetEl === (els && els.projectDeleteError) || id === "project-delete-error") {
    model.patchSection("projectDeleteDialog", { error: descriptor });
    return true;
  }
  if (targetEl === (els && els.omniAddVoiceFeedback) || id === "omni-add-voice-feedback") {
    model.patchSection("omniAddVoiceDialog", { error: descriptor });
    return true;
  }
  if (targetEl === (els && els.omniDeleteVoiceFeedback) || id === "omni-delete-voice-feedback") {
    model.patchSection("omniDeleteVoiceDialog", { error: descriptor });
    return true;
  }
  if (targetEl === (els && els.m4bExportFeedback) || id === "m4b-export-feedback") {
    model.patchSection("m4bExportDialog", { error: descriptor });
    return true;
  }
  if (targetEl === (els && els.projectImportPreviewError) || id === "project-import-preview-error") {
    model.patchSection("projectImportDialog", { previewError: descriptor });
    return true;
  }
  if (targetEl === (els && els.projectImportSourceError) || id === "project-import-source-error") {
    model.patchSection("projectImportDialog", { sourceError: descriptor });
    return true;
  }
  if (targetEl === (els && els.projectImportSubmitError) || id === "project-import-submit-error") {
    model.patchSection("projectImportDialog", { submitError: descriptor });
    return true;
  }
  return false;
}

export function setFooterStatusInModel(
  sessionOrModel,
  message = "",
  tone = "info",
  { announce = true, i18nKey = "", i18nParams = null } = {},
) {
  const model = resolveModel(sessionOrModel);
  if (!model) return false;
  const descriptor = createFeedbackDescriptor(message, tone, {
    i18nKey,
    i18nParams,
    announce,
  });
  model.patchSection("page", { footerStatus: descriptor });
  return true;
}

export function clearAllSettingsFeedbackInModel(sessionOrModel) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.update((prev) => ({
    page: Object.freeze({ ...prev.page, footerStatus: EMPTY_FEEDBACK }),
    ai: Object.freeze({ ...prev.ai, probeFeedback: EMPTY_FEEDBACK }),
    tts: Object.freeze({
      ...prev.tts,
      detectBundleFeedback: EMPTY_FEEDBACK,
      probeTtsFeedback: EMPTY_FEEDBACK,
      probeFfmpegFeedback: EMPTY_FEEDBACK,
      omniVoicesFeedback: EMPTY_FEEDBACK,
    }),
    voicePreview: Object.freeze({
      ...prev.voicePreview,
      feedback: EMPTY_FEEDBACK,
      feedbackRole: "status",
    }),
  }));
}

export function patchSettingsPageModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("page", partialOrUpdater);
}

export function patchSettingsAiModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("ai", partialOrUpdater);
}

export function patchSettingsTtsModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("tts", partialOrUpdater);
}

export function patchSettingsOverviewModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("overview", partialOrUpdater);
}

export function patchVoiceLibraryModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("voiceLibrary", partialOrUpdater);
}

export function patchOmniDetailModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("omniDetail", partialOrUpdater);
}

export function patchVoicePreviewModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("voicePreview", partialOrUpdater);
}

export function setInstallSlotInModel(sessionOrModel, slotKey, descriptor) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.setInstallSlot(slotKey, descriptor);
}

export function patchProjectContextMenuModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("projectContextMenu", partialOrUpdater);
}

export function patchProjectRenameDialogModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("projectRenameDialog", partialOrUpdater);
}

export function patchProjectDeleteDialogModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("projectDeleteDialog", partialOrUpdater);
}

export function patchCreateProjectDialogModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("createProjectDialog", partialOrUpdater);
}

export function patchVoiceDialogModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("voiceDialog", partialOrUpdater);
}

export function patchConsentDialogModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("consentDialog", partialOrUpdater);
}

export function patchUncertainDialogModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("uncertainDialog", partialOrUpdater);
}

export function patchSingleVoiceDialogModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("singleVoiceDialog", partialOrUpdater);
}

export function patchOmniAddVoiceDialogModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("omniAddVoiceDialog", partialOrUpdater);
}

export function patchOmniDeleteVoiceDialogModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("omniDeleteVoiceDialog", partialOrUpdater);
}

export function patchM4bExportDialogModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("m4bExportDialog", partialOrUpdater);
}

export function patchProjectImportDialogModel(sessionOrModel, partialOrUpdater) {
  const model = resolveModel(sessionOrModel);
  if (!model) return;
  model.patchSection("projectImportDialog", partialOrUpdater);
}
