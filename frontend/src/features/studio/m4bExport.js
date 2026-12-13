import { EMPTY_FEEDBACK, createFeedbackDescriptor } from "../settings/presentation/feedback.js";
import { patchM4bExportDialogModel } from "../settings/presentation/updaters.js";

export const MAX_M4B_COVER_BYTES = 5 * 1024 * 1024;

const ALLOWED_COVER_MIMES = new Set(["image/jpeg", "image/jpg", "image/png"]);
const ALLOWED_COVER_EXT_RE = /\.(jpe?g|png)$/i;
const M4B_SCOPE_KEYS = ["volume_id", "language", "run", "rev"];

export function buildM4bExportUrl(projectId, mergedDownloadUrl) {
  const pid = encodeURIComponent(String(projectId || ""));
  const query = new URLSearchParams();
  try {
    const parsed = new URL(String(mergedDownloadUrl || ""), "http://localhost/");
    for (const key of M4B_SCOPE_KEYS) {
      const val = (parsed.searchParams.get(key) || "").trim();
      if (val) query.set(key, val);
    }
  } catch (_err) {
    // Ignore malformed URL; return base endpoint.
  }
  const qs = query.toString();
  return qs ? `/api/projects/${pid}/audio/m4b?${qs}` : `/api/projects/${pid}/audio/m4b`;
}

export function resolveM4bDefaultTitle(detail, mergedDownloadUrl) {
  const projectTitle = typeof detail?.title === "string" ? detail.title.trim() : "";
  const volumes = Array.isArray(detail?.volumes) ? detail.volumes : [];
  try {
    const parsed = new URL(String(mergedDownloadUrl || ""), "http://localhost/");
    const volumeId = (parsed.searchParams.get("volume_id") || "").trim();
    const volume = volumeId === "all"
      ? volumes[0]
      : volumes.find((item) => String(item?.id) === volumeId);
    const epubTitle = typeof volume?.m4b_title === "string" ? volume.m4b_title.trim() : "";
    return epubTitle || projectTitle;
  } catch (_err) {
    return projectTitle;
  }
}

export function validateM4bCoverFile(file) {
  if (!file) return null;
  const name = typeof file.name === "string" ? file.name.trim() : "";
  const type = typeof file.type === "string" ? file.type.trim().toLowerCase() : "";
  if (typeof file.size === "number" && file.size <= 0) {
    return "Tệp ảnh bìa trống hoặc không đọc được.";
  }
  if (type && !ALLOWED_COVER_MIMES.has(type)) {
    return "Chỉ hỗ trợ ảnh JPEG hoặc PNG.";
  }
  if ((name.includes(".") || !type) && !ALLOWED_COVER_EXT_RE.test(name)) {
    return "Chỉ hỗ trợ ảnh JPEG hoặc PNG.";
  }
  if (typeof file.size === "number" && file.size > MAX_M4B_COVER_BYTES) {
    return "Ảnh bìa không được vượt quá 5 MiB.";
  }
  return null;
}

export function resolveSafeM4bDownloadUrl(rawUrl, projectId, baseHref = "http://localhost/") {
  const raw = String(rawUrl || "").trim();
  const pid = String(projectId || "").trim();
  if (!raw || !pid) return null;
  try {
    const base = new URL(baseHref);
    const resolved = new URL(raw, base);
    if (resolved.origin !== base.origin) return null;
    const encodedPrefix = `/api/projects/${encodeURIComponent(pid)}/audio/`;
    const rawPrefix = `/api/projects/${pid}/audio/`;
    if (!resolved.pathname.startsWith(encodedPrefix) && !resolved.pathname.startsWith(rawPrefix)) {
      return null;
    }
    return resolved.href;
  } catch (_err) {
    return null;
  }
}

export function triggerNativeM4bDownload(doc, safeUrl) {
  if (!doc || !safeUrl) return false;
  const link = doc.createElement("a");
  link.href = safeUrl;
  link.setAttribute("download", "");
  link.hidden = true;
  link.style.display = "none";
  if (doc.body) {
    doc.body.appendChild(link);
    try {
      link.click();
    } finally {
      link.remove();
    }
  } else {
    link.click();
  }
  return true;
}

export function createM4bExportModule(ctx) {
  const { state, els, actions, core, dialogOpeners, notify } = ctx;

  const setError = (i18nKey = "", rawMessage = "") => {
    const error = rawMessage
      ? createFeedbackDescriptor(rawMessage, "error")
      : i18nKey
        ? createFeedbackDescriptor("", "error", { i18nKey })
        : EMPTY_FEEDBACK;
    patchM4bExportDialogModel(ctx.settingsPresentation, { error });
  };

  const getCoverFile = () => (els.m4bCoverInput?.files?.[0]) || null;

  const resetInputs = () => {
    if (els.m4bExportForm && typeof els.m4bExportForm.reset === "function") {
      els.m4bExportForm.reset();
    } else if (els.m4bCoverInput) {
      els.m4bCoverInput.value = "";
    }
  };

  const formatScopeSummary = (pending) => {
    if (!pending?.scopeLabel) return "";
    return pending.editionLanguageLabel
      ? core.t("Phạm vi xuất: {language} · {scope}", {
          language: pending.editionLanguageLabel,
          scope: pending.scopeLabel,
        })
      : core.t("Phạm vi xuất: {scope}", { scope: pending.scopeLabel });
  };

  const setBusy = (busy) => {
    state.m4bExportBusy = Boolean(busy);
    patchM4bExportDialogModel(ctx.settingsPresentation, { busy: state.m4bExportBusy });
    notify();
    actions.renderOutputPane(state.projectDetail);
  };

  const restoreOpenerOrFallbackFocus = (openerBeforeClose) => {
    if (openerBeforeClose && openerBeforeClose.isConnected !== false && !openerBeforeClose.hidden && !openerBeforeClose.disabled) {
      core.safeFocus(openerBeforeClose);
      return;
    }
    const fallback = [els.primaryActionBtn, els.outputPane, els.mobileOutputBtn, els.readerPane].find(
      (el) => el && el.isConnected !== false && !el.hidden && !el.disabled,
    );
    core.safeFocus(fallback || null);
  };

  function openM4bExportDialog(opener = null) {
    if (!els.m4bExportDialog || state.disposed || state.m4bExportBusy || state.busyUpload) return;
    const detail = state.projectDetail;
    const mergedDesc = detail ? actions.resolveMergedAudioDescriptor(detail) : null;
    if (!detail?.id || !mergedDesc?.downloadUrl) {
      core.showToast(core.t("Chưa có bản MP3 gộp khả dụng để xuất M4B."), "error");
      return;
    }

    state.m4bExportSeq += 1;
    resetInputs();
    state.pendingM4bExport = {
      projectId: detail.id,
      mergedDownloadUrl: mergedDesc.downloadUrl,
      scopeLabel: mergedDesc.scopeLabel,
      editionLanguageLabel: mergedDesc.editionLanguageLabel || "",
    };

    patchM4bExportDialogModel(ctx.settingsPresentation, (prev) => ({
      open: true,
      busy: false,
      scopeSummary: formatScopeSummary(state.pendingM4bExport),
      titleInitial: resolveM4bDefaultTitle(detail, mergedDesc.downloadUrl),
      formSyncSeq: prev.formSyncSeq + 1,
      hasCover: false,
      error: EMPTY_FEEDBACK,
    }));
    notify();

    core.openModalWithReturnFocus(els.m4bExportDialog, {
      opener: opener || els.exportM4bBtn,
      initialFocus: els.m4bTitleInput,
    });
    if (els.m4bTitleInput && typeof els.m4bTitleInput.select === "function") {
      els.m4bTitleInput.select();
    }
  }

  function closeM4bExportDialog({ restoreFocus = true, force = false } = {}) {
    if (!els.m4bExportDialog || (!force && state.m4bExportBusy)) return;
    const opener = dialogOpeners.get(els.m4bExportDialog);
    state.m4bExportSeq += 1;
    state.m4bExportBusy = false;
    state.pendingM4bExport = null;
    resetInputs();
    patchM4bExportDialogModel(ctx.settingsPresentation, (prev) => ({
      open: false,
      busy: false,
      scopeSummary: "",
      titleInitial: "",
      formSyncSeq: prev.formSyncSeq + 1,
      hasCover: false,
      error: EMPTY_FEEDBACK,
    }));
    notify();
    core.closeModalAndRestoreFocus(els.m4bExportDialog, { restoreFocus });
    if (restoreFocus) restoreOpenerOrFallbackFocus(opener);
  }

  function handleM4bExportDialogCancel(event) {
    if (state.m4bExportBusy) {
      event?.preventDefault?.();
      return;
    }
    const opener = els.m4bExportDialog ? dialogOpeners.get(els.m4bExportDialog) : null;
    state.m4bExportSeq += 1;
    state.pendingM4bExport = null;
    resetInputs();
    patchM4bExportDialogModel(ctx.settingsPresentation, (prev) => ({
      open: false,
      busy: false,
      scopeSummary: "",
      titleInitial: "",
      formSyncSeq: prev.formSyncSeq + 1,
      hasCover: false,
      error: EMPTY_FEEDBACK,
    }));
    notify();
    if (els.m4bExportDialog) {
      core.restoreModalOpenerFocus(els.m4bExportDialog);
      core.syncToastHost();
      restoreOpenerOrFallbackFocus(opener);
    }
  }

  function handleM4bTitleInput() {
    setError("");
  }

  function handleM4bCoverChange() {
    const file = getCoverFile();
    patchM4bExportDialogModel(ctx.settingsPresentation, { hasCover: Boolean(file) });
    const coverErr = validateM4bCoverFile(file);
    setError(coverErr || "");
  }

  function handleM4bCoverClear() {
    if (state.m4bExportBusy) return;
    if (els.m4bCoverInput) els.m4bCoverInput.value = "";
    patchM4bExportDialogModel(ctx.settingsPresentation, { hasCover: false });
    setError("");
    core.safeFocus(els.m4bCoverInput);
  }

  function rerenderOpenM4bExportDialogLocalized() {
    if (!els.m4bExportDialog?.open || !state.pendingM4bExport) return;
    const pending = state.pendingM4bExport;
    const mergedDesc = state.projectDetail?.id === pending.projectId
      ? actions.resolveMergedAudioDescriptor(state.projectDetail)
      : null;
    const localizedScope = mergedDesc?.downloadUrl === pending.mergedDownloadUrl
      ? { ...pending, scopeLabel: mergedDesc.scopeLabel, editionLanguageLabel: mergedDesc.editionLanguageLabel || "" }
      : pending;
    patchM4bExportDialogModel(ctx.settingsPresentation, {
      scopeSummary: formatScopeSummary(localizedScope),
    });
  }

  async function handleM4bExportSubmit(event) {
    event?.preventDefault?.();
    if (state.disposed || state.m4bExportBusy) return;

    const pending = state.pendingM4bExport;
    if (!pending?.projectId || !pending.mergedDownloadUrl) {
      setError("Bản MP3 gộp hiện tại đã thay đổi hoặc không còn khả dụng. Hãy đóng hộp thoại và mở lại từ bản mới nhất.");
      return;
    }

    const title = String(els.m4bTitleInput?.value || "").trim();
    const coverFile = getCoverFile();
    const coverErr = validateM4bCoverFile(coverFile);
    if (coverErr) {
      setError(coverErr);
      core.safeFocus(els.m4bCoverInput);
      return;
    }

    const liveMerged = state.projectDetail?.id === pending.projectId
      ? actions.resolveMergedAudioDescriptor(state.projectDetail)
      : null;
    if (state.selectedProjectId !== pending.projectId || liveMerged?.downloadUrl !== pending.mergedDownloadUrl) {
      setError("Bản MP3 gộp hiện tại đã thay đổi hoặc không còn khả dụng. Hãy đóng hộp thoại và mở lại từ bản mới nhất.");
      return;
    }

    const formData = new FormData();
    formData.append("title", title);
    const author = String(els.m4bAuthorInput?.value || "").trim();
    const narrator = String(els.m4bNarratorInput?.value || "").trim();
    if (author) formData.append("author", author);
    if (narrator) formData.append("narrator", narrator);
    if (coverFile) formData.append("cover", coverFile);

    const reqSeq = ++state.m4bExportSeq;
    setError("");
    setBusy(true);

    try {
      const resp = await actions.apiRequest(buildM4bExportUrl(pending.projectId, pending.mergedDownloadUrl), {
        method: "POST",
        body: formData,
      });
      if (state.disposed || reqSeq !== state.m4bExportSeq) return;

      const win = core.getWin();
      const safeUrl = resolveSafeM4bDownloadUrl(resp?.download_url, pending.projectId, win?.location?.href || "http://localhost/");
      if (!safeUrl) {
        setBusy(false);
        setError("Máy chủ không trả về liên kết tải M4B hợp lệ.");
        core.safeFocus(els.m4bExportSubmitBtn);
        return;
      }

      setBusy(false);
      triggerNativeM4bDownload(core.getDoc(), safeUrl);
      closeM4bExportDialog({ restoreFocus: true, force: true });
      core.showToast(core.t("Đã tạo tệp M4B. Đang tải xuống…"), "success");
    } catch (err) {
      if (state.disposed || reqSeq !== state.m4bExportSeq) return;
      setBusy(false);
      if (err?.name === "AbortError") return;

      const isStale = Boolean(
        err && (err.status === 409 || err.status === 404 ||
          err.code === "stale_revision" || err.code === "stale_run" || err.code === "merged_audio_not_available"),
      );
      if (isStale) {
        setError(
          err.message ? "" : "Bản MP3 gộp đã cũ hoặc không còn hiệu lực. Đang tải lại trạng thái mới nhất…",
          err.message || "",
        );
        actions.loadProject(pending.projectId, state.selectedVolumeId, { silent: true, preserveView: true }).catch(() => {});
      } else {
        setError(err?.message ? "" : "Không thể xuất tệp M4B lúc này.", err?.message || "");
      }
      core.safeFocus(els.m4bExportSubmitBtn || els.m4bTitleInput);
    }
  }

  return {
    openM4bExportDialog,
    closeM4bExportDialog,
    handleM4bExportDialogCancel,
    handleM4bTitleInput,
    handleM4bCoverChange,
    handleM4bCoverClear,
    handleM4bExportSubmit,
    rerenderOpenM4bExportDialogLocalized,
  };
}
