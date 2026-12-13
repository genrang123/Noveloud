import {
  NORMAL_POLL_MS,
  PAUSE_FAST_POLL_MS,
  PAUSE_FAST_POLL_WINDOW_MS,
} from "./constants.js";
import { patchCreateProjectDialogModel } from "../settings/presentation/updaters.js";

export function createWorkspaceLoaderModule(ctx) {
  const { state, els, actions, core, lifecycle, notify, workspacePresentation } = ctx;

  function stopPolling() {
    if (state.pollTimer !== null) {
      lifecycle.clearTimeout(state.pollTimer);
      state.pollTimer = null;
    }
  }

  function getPollingDelayMs() {
    const detail = state.projectDetail;
    if (detail && detail.job && detail.job.active && actions.isJobPausing(detail)) {
      const entry = actions.getPendingPauseForDetail(detail);
      const jobKey = `${detail.id}:${detail.active_run_number || 0}:${detail.job.job_id || ""}`;
      let startedAt = entry ? entry.startedAt : 0;
      if (!startedAt) {
        if (!state.pauseFastPollWindow || state.pauseFastPollWindow.key !== jobKey) {
          state.pauseFastPollWindow = { key: jobKey, startedAt: Date.now() };
        }
        startedAt = state.pauseFastPollWindow.startedAt;
      }
      if (Date.now() - startedAt < PAUSE_FAST_POLL_WINDOW_MS) {
        return PAUSE_FAST_POLL_MS;
      }
    } else {
      state.pauseFastPollWindow = null;
    }
    return NORMAL_POLL_MS;
  }

  function schedulePolling() {
    stopPolling();
    if (state.disposed) return;
    const detail = state.projectDetail;
    const jobActive = Boolean(detail && detail.job && detail.job.active);
    const otherActive = state.projects.some((p) => p.job_active);
    if (!jobActive && !otherActive) {
      state.pauseFastPollWindow = null;
      return;
    }
    const delayMs = getPollingDelayMs();
    state.pollTimer = lifecycle.setTimeout(async () => {
      state.pollTimer = null;
      if (state.disposed) return;
      try {
        const selectedSummary = state.projects.find((p) => p.id === state.selectedProjectId);
        const selectedRunning = Boolean(
          (state.projectDetail && state.projectDetail.job && state.projectDetail.job.active)
          || (selectedSummary && selectedSummary.job_active),
        );
        if (state.projectDetail && state.selectedProjectId && selectedRunning) {
          await pollActiveProjectJob();
        } else {
          await refreshProjects();
        }
      } catch (_err) {
        // Keep polling resilient on transient errors.
      }
      if (!state.disposed) {
        schedulePolling();
      }
    }, delayMs);
  }

  async function pollActiveProjectJob() {
    if (state.disposed) return;
    const detail = state.projectDetail;
    if (!detail) return;
    const pid = detail.id;
    const pollId = ++state.pollSeq;
    const pollLocaleEpoch = state.localeEpoch;
    const runParam = Number.isInteger(detail.active_run_number) ? `?expected_run_number=${detail.active_run_number}` : "";
    let pollData = null;
    try {
      pollData = await actions.apiRequest(`/api/projects/${encodeURIComponent(pid)}/job${runParam}`);
    } catch (err) {
      if (state.disposed || pollId !== state.pollSeq || pollLocaleEpoch !== state.localeEpoch) return;
      if (err && err.code === "stale_run" && state.selectedProjectId === pid) {
        actions.clearPendingPause(pid);
        await loadProject(pid, state.selectedVolumeId, { silent: true, liveProgress: true });
      }
      return;
    }
    if (
      state.disposed ||
      pollId !== state.pollSeq ||
      pollLocaleEpoch !== state.localeEpoch ||
      !pollData ||
      !pollData.job ||
      state.selectedProjectId !== pid ||
      !state.projectDetail ||
      state.projectDetail.id !== pid
    ) {
      return;
    }
    const nextJob = pollData.job;
    const prevPhase = state.lastJobPhase;
    const prevStatus = state.lastJobStatus;
    const prevJobId = state.lastJobId;
    const prevProgressDone = state.lastJobProgressDone;
    const prevProgressTotal = state.lastJobProgressTotal;
    const prevUpdatedAt = state.lastJobUpdatedAt;
    const changedIds = Array.isArray(nextJob.changed_chapter_ids) ? nextJob.changed_chapter_ids : [];
    const nextJobId = typeof nextJob.job_id === "string" ? nextJob.job_id : "";
    const nextStatus = typeof nextJob.status === "string" ? nextJob.status : "";
    const nextProgressDone = Number(nextJob.progress_done) || 0;
    const nextProgressTotal = Number(nextJob.progress_total) || 0;
    const nextUpdatedAt = typeof nextJob.updated_at === "string" ? nextJob.updated_at : "";

    const phaseChanged = nextJob.phase !== prevPhase;
    const statusChanged = nextStatus !== prevStatus;
    const jobChanged = Boolean(nextJobId && nextJobId !== prevJobId);
    const chaptersGrew = changedIds.length > state.lastJobChangedCount;
    const progressChanged = nextProgressDone !== prevProgressDone || nextProgressTotal !== prevProgressTotal;
    const updatedWhileActive = Boolean(nextJob.active && nextUpdatedAt && nextUpdatedAt !== prevUpdatedAt);
    const finishedNow = !nextJob.active;

    state.lastJobPhase = nextJob.phase;
    state.lastJobStatus = nextStatus;
    state.lastJobId = nextJobId;
    state.lastJobChangedCount = changedIds.length;
    state.lastJobProgressDone = nextProgressDone;
    state.lastJobProgressTotal = nextProgressTotal;
    state.lastJobUpdatedAt = nextUpdatedAt;

    state.projectDetail.job = nextJob;
    if (finishedNow && nextStatus === "uncertain" && actions.jobMatchesDetailExactScope(state.projectDetail, nextJob)) {
      const phase = state.projectDetail.phases?.find((item) => item.id === nextJob.phase);
      if (phase) phase.state = "uncertain";
    }
    actions.reconcilePendingPause(state.projectDetail);
    notify();
    const pausingNow = actions.isJobPausing(state.projectDetail);

    if (finishedNow || statusChanged) {
      actions.renderOutputPane(state.projectDetail);
      actions.renderSelectedPhasePanel(state.projectDetail);
    } else {
      actions.renderJobStatusBox(
        state.projectDetail,
        actions.inspectNextPhaseBlocker(state.projectDetail),
        actions.resolvePrimaryOutputAction(state.projectDetail),
      );
    }

    if (phaseChanged || jobChanged || chaptersGrew || finishedNow) {
      await Promise.all([
        refreshProjects().catch(() => {}),
        loadProject(pid, state.selectedVolumeId, {
          silent: true,
          background: true,
          liveProgress: true,
          changedChapterIds: changedIds,
        }),
      ]);
    } else if ((!pausingNow && nextJob.active) || progressChanged || updatedWhileActive) {
      await loadProject(pid, state.selectedVolumeId, {
        silent: true,
        background: true,
        liveProgress: true,
        changedChapterIds: changedIds,
        skipAuxFetches: true,
      });
    }
  }

  async function refreshStatus() {
    const data = await actions.apiRequest("/api/status");
    if (state.disposed) return;
    state.status = data;
    notify();
    actions.renderGlobalReadiness();
  }

  async function refreshProjects() {
    const data = await actions.apiRequest("/api/projects");
    if (state.disposed) return;
    state.projects = Array.isArray(data.projects) ? data.projects : [];
    notify();
    actions.renderProjectList();
  }

  async function loadVoices(projectId, volumeId, { seq, language = "" } = {}) {
    const vSeq = ++state.voicesSeq;
    const fetchEpoch = state.ttsInstallMutationEpoch;
    const lang = language || (state.projectDetail && state.projectDetail.id === projectId ? actions.getEditionLanguage(state.projectDetail) : "");
    const query = actions.buildVolumeQuery(volumeId, lang);
    try {
      const data = await actions.apiRequest(`/api/projects/${encodeURIComponent(projectId)}/voices${query}`);
      if (state.disposed || vSeq !== state.voicesSeq || (seq !== undefined && seq !== state.loadRequestSeq)) return null;
      state.voicesData = data;
      notify();
      if (data && data.tts_install && typeof data.tts_install === "object") {
        actions.ingestTtsInstallPayload(data.tts_install, {
          fallbackEngine: data.engine || "",
          fromVoicesEpoch: fetchEpoch,
        });
      }
      actions.renderVoicesList(data);
      if (els.voiceDialog && els.voiceDialog.open && state.pendingVoiceRole) {
        actions.renderVoiceDialogTtsInstall(data);
      }
      return data;
    } catch (_err) {
      return null;
    }
  }

  async function loadRuns(projectId, { seq } = {}) {
    try {
      const data = await actions.apiRequest(`/api/projects/${encodeURIComponent(projectId)}/runs`);
      if (state.disposed || (seq !== undefined && seq !== state.loadRequestSeq)) return null;
      state.runsData = data;
      notify();
      actions.renderRunsPicker(data);
      return data;
    } catch (_err) {
      return null;
    }
  }

  async function loadProject(projectId, volumeId = undefined, opts = {}) {
    if (state.disposed) return null;
    const isSilent = Boolean(opts.silent);
    const isBackground = Boolean(opts.background);
    const liveProgress = Boolean(opts.liveProgress);
    const requestedVolumeId = actions.parsePositiveVolumeId(volumeId) ?? undefined;
    const reqId = ++state.loadRequestSeq;
    const prevDetailBeforeFetch = state.projectDetail;
    const isScopeSwitch = Boolean(
      !isBackground && (
        !prevDetailBeforeFetch ||
        prevDetailBeforeFetch.id !== projectId ||
        (requestedVolumeId !== undefined && prevDetailBeforeFetch.selected_volume_id !== requestedVolumeId)
      ),
    );

    if (!isBackground) {
      state.pollSeq += 1;
      state.selectedProjectId = projectId;
      state.selectedVolumeId = requestedVolumeId;
      state.pendingProjectId = (!prevDetailBeforeFetch || prevDetailBeforeFetch.id !== projectId)
        ? projectId
        : null;
      notify();
      if (isScopeSwitch) {
        actions.setPhaseControlsInert(true);
      }
      actions.renderProjectList();
    }

    let detail;
    try {
      const reqLang = typeof opts.language === "string"
        ? opts.language
        : (prevDetailBeforeFetch && prevDetailBeforeFetch.id === projectId ? actions.getEditionLanguage(prevDetailBeforeFetch) : "");
      const query = actions.buildVolumeQuery(requestedVolumeId, reqLang);
      detail = await actions.apiRequest(`/api/projects/${encodeURIComponent(projectId)}${query}`);
    } catch (err) {
      if (!state.disposed && reqId === state.loadRequestSeq) {
        const hadTransition = Boolean(state.scopeTransitioning || state.pendingProjectId);
        state.pendingProjectId = null;
        state.scopeTransitioning = false;
        notify();
        if (hadTransition) {
          if (state.projectDetail) {
            state.selectedProjectId = state.projectDetail.id;
            state.selectedVolumeId = state.projectDetail.selected_volume_id;
            actions.renderProjectList();
            actions.renderVolumeAndChapters(state.projectDetail);
            actions.renderSelectedPhasePanel(state.projectDetail);
            actions.renderOutputPane(state.projectDetail);
          } else {
            actions.renderProjectList();
          }
        }
      }
      throw err;
    }
    if (state.disposed || reqId !== state.loadRequestSeq) return null;
    if (isBackground && state.selectedProjectId !== projectId) return null;

    state.pendingProjectId = null;
    state.scopeTransitioning = false;
    const prevDetail = state.projectDetail;
    const prevChapter = prevDetail && state.selectedChapterId
      ? (prevDetail.chapters || []).find((c) => c.id === state.selectedChapterId)
      : null;

    if (prevDetail && prevDetail.id !== detail.id) {
      state.selectedChapterId = null;
      state.revealedChapterActionKey = "";
    } else if (
      prevDetail && (
        prevDetail.selected_volume_id !== detail.selected_volume_id ||
        prevDetail.active_run_number !== detail.active_run_number
      )
    ) {
      state.revealedChapterActionKey = "";
    }
    state.selectedProjectId = detail.id;
    state.selectedVolumeId = detail.selected_volume_id === undefined ? null : detail.selected_volume_id;
    state.projectDetail = detail;
    if (!isBackground) {
      actions.rememberProject(detail.id);
      const vols = Array.isArray(detail.volumes) ? detail.volumes : [];
      if (vols.length <= 1) {
        actions.forgetProjectVolume(detail.id);
      } else if (opts.rememberScope) {
        actions.rememberProjectVolume(detail.id, detail.selected_volume_id);
      }
    }
    state.lastJobPhase = detail.job ? detail.job.phase : null;
    state.lastJobStatus = detail.job && typeof detail.job.status === "string" ? detail.job.status : "";
    state.lastJobId = detail.job && typeof detail.job.job_id === "string" ? detail.job.job_id : "";
    state.lastJobChangedCount = detail.job && Array.isArray(detail.job.changed_chapter_ids)
      ? detail.job.changed_chapter_ids.length
      : 0;
    state.lastJobProgressDone = detail.job ? (Number(detail.job.progress_done) || 0) : 0;
    state.lastJobProgressTotal = detail.job ? (Number(detail.job.progress_total) || 0) : 0;
    state.lastJobUpdatedAt = detail.job && typeof detail.job.updated_at === "string" ? detail.job.updated_at : "";
    actions.reconcilePendingPause(detail);
    notify();

    const activeChapter = actions.getSelectedChapter(detail);
    const commitLoadedShell = () => {
      actions.renderProjectList();
      actions.renderVolumeAndChapters(detail);
      actions.renderOutputPane(detail);
    };
    if (workspacePresentation) {
      workspacePresentation.batch(commitLoadedShell);
    } else {
      commitLoadedShell();
    }
    actions.renderReaderHeader(detail, activeChapter, { liveProgress });

    const translationStateChanged = Boolean(
      activeChapter &&
      (!prevChapter ||
        prevChapter.id !== activeChapter.id ||
        prevChapter.translation_state !== activeChapter.translation_state ||
        Boolean(prevChapter.included !== false) !== Boolean(activeChapter.included !== false) ||
        Boolean(prevChapter.blocker) !== Boolean(activeChapter.blocker) ||
        (Array.isArray(opts.changedChapterIds) && opts.changedChapterIds.includes(activeChapter.id))),
    );

    if (!isBackground || translationStateChanged) {
      const reader = core.readerApi();
      if (reader) {
        await reader.loadChapter({
          projectId: detail.id,
          chapter: activeChapter,
          detail,
          audioAvailable: Boolean(activeChapter && activeChapter.audio_ready && !activeChapter.audio_stale),
          preserveScroll: Boolean(opts.preserveView || isBackground),
        });
      }
    }
    if (state.disposed) return null;

    actions.syncPlayerForChapter(detail, activeChapter, { autoplay: false });

    if (!opts.skipAuxFetches) {
      loadVoices(detail.id, detail.selected_volume_id, { seq: reqId, language: actions.getEditionLanguage(detail) });
      loadRuns(detail.id, { seq: reqId });
    }

    const fx = core.feedbackFx();
    if (fx && typeof fx.observeProjectDetail === "function") {
      fx.observeProjectDetail(detail, { targetEl: els.phaseStrip });
    }
    actions.maybeCompleteOwnedPrimaryRun(detail, { live: liveProgress });

    schedulePolling();
    if (!isSilent) {
      core.showToast("");
    }
    return detail;
  }

  function renderEmptyWorkspace() {
    state.selectedProjectId = null;
    state.pendingProjectId = null;
    state.selectedVolumeId = undefined;
    state.selectedChapterId = null;
    state.revealedChapterActionKey = "";
    actions.closeProjectContextMenu();
    state.projectDetail = null;
    state.voicesData = null;
    state.runsData = null;
    state.pendingPauses.clear();
    state.pauseFastPollWindow = null;
    notify();
    const commitEmptyShell = () => {
      actions.renderProjectList();
      actions.renderVolumeAndChapters(null);
      actions.renderRunsPicker(null);
      actions.renderOutputPane(null);
    };
    if (workspacePresentation) {
      workspacePresentation.batch(commitEmptyShell);
    } else {
      commitEmptyShell();
    }
    actions.renderReaderHeader(null, null);
    actions.renderSidebarTtsInstall(null);
    actions.renderPhaseAssignVoicesTtsInstall();
    const player = core.playerApi();
    if (player) player.clearTrack();
    const reader = core.readerApi();
    if (reader) {
      reader.renderEmptyLibrary((state.status && state.status.max_upload_mb) || 100);
    }
  }

  function triggerAppendVolumePicker() {
    const targetPid = (state.projectDetail && state.projectDetail.id) || state.selectedProjectId;
    if (state.busyUpload || !targetPid || !els.appendFileInput) return;
    state.pendingAppendProjectId = targetPid;
    state.pendingAppendRunNumber = (
      state.projectDetail &&
      state.projectDetail.id === targetPid &&
      Number.isInteger(state.projectDetail.active_run_number) &&
      state.projectDetail.active_run_number > 0
    )
      ? state.projectDetail.active_run_number
      : null;
    els.appendFileInput.click();
  }

  async function activateImportedProjectDetail(detail, mode = "import") {
    if (!detail || state.disposed) return;

    state.loadRequestSeq += 1;
    state.selectedProjectId = detail.id;
    state.selectedVolumeId = detail.selected_volume_id;
    state.selectedChapterId = null;
    state.projectDetail = detail;
    actions.rememberProject(detail.id);
    if (Array.isArray(detail.volumes) && detail.volumes.length > 1) {
      actions.rememberProjectVolume(detail.id, detail.selected_volume_id);
    } else {
      actions.forgetProjectVolume(detail.id);
    }

    let refreshFailed = false;
    try {
      await refreshProjects();
    } catch (_err) {
      refreshFailed = true;
    }
    if (state.disposed) return;
    if (!state.projects.some((p) => p && p.id === detail.id)) {
      state.projects = [
        {
          id: detail.id,
          title: detail.title || detail.id,
          job_active: Boolean(detail.job && detail.job.active),
        },
        ...state.projects,
      ];
    }
    await refreshStatus().catch(() => {});
    if (state.disposed) return;
    notify();

    try {
      await loadProject(detail.id, detail.selected_volume_id, { silent: true });
    } catch (err) {
      if (state.disposed) return;
      actions.renderProjectList();
      actions.renderVolumeAndChapters(detail);
      actions.renderReaderHeader(detail, actions.getSelectedChapter(detail));
      actions.renderOutputPane(detail);
      core.showToast((err && err.message) || core.t("Không thể tải lại dự án."), "error");
      return;
    }
    if (state.disposed) return;
    if (refreshFailed) {
      actions.renderProjectList();
    }

    core.showToast(
      mode === "import"
        ? core.t('Đã tạo dự án "{title}".', { title: detail.title })
        : core.t('Đã thêm tập mới vào "{title}".', { title: detail.title }),
      "success",
    );
    const fx = core.feedbackFx();
    if (fx && typeof fx.onImportSuccess === "function") {
      fx.onImportSuccess({ mode, targetEl: els.toastBanner });
    }
  }

  async function uploadStoryFile(file, mode, explicitAppendProjectId = null) {
    if (!file || state.busyUpload || state.importSubmitBusy) return;
    if (mode === "import") {
      return actions.startBookImportPreview(file);
    }
    const lower = (file.name || "").toLowerCase();
    if (!lower.endsWith(".epub") && !lower.endsWith(".pdf")) {
      core.showToast(core.t("Chỉ hỗ trợ tệp định dạng .epub hoặc .pdf."), "error");
      return;
    }
    const appendProjectId = explicitAppendProjectId || state.pendingAppendProjectId || (state.projectDetail ? state.projectDetail.id : state.selectedProjectId);
    if (!appendProjectId) {
      core.showToast(core.t("Chưa xác định được dự án để thêm tập."), "error");
      return;
    }
    const appendRunNumber =
      Number.isInteger(state.pendingAppendRunNumber) &&
      state.pendingAppendRunNumber > 0 &&
      (!explicitAppendProjectId || explicitAppendProjectId === state.pendingAppendProjectId)
        ? state.pendingAppendRunNumber
        : (
          state.projectDetail &&
          state.projectDetail.id === appendProjectId &&
          Number.isInteger(state.projectDetail.active_run_number) &&
          state.projectDetail.active_run_number > 0
            ? state.projectDetail.active_run_number
            : null
        );

    state.busyUpload = true;
    patchCreateProjectDialogModel(ctx.settingsPresentation, { busyUpload: true });
    notify();
    core.closeModalAndRestoreFocus(els.createDialog, { restoreFocus: false });
    actions.renderReaderHeader(state.projectDetail, actions.getSelectedChapter(state.projectDetail));
    actions.renderOutputPane(state.projectDetail);
    core.showToast(core.t('Đang thêm tập từ "{name}"…', { name: file.name }));

    try {
      const appendRunQuery = Number.isInteger(appendRunNumber) && appendRunNumber > 0
        ? `?expected_run_number=${encodeURIComponent(String(appendRunNumber))}`
        : "";
      const targetUrl = `/api/projects/${encodeURIComponent(appendProjectId)}/volumes${appendRunQuery}`;
      const detail = await actions.apiRequest(targetUrl, {
        method: "POST",
        headers: {
          "Content-Type": "application/octet-stream",
          "X-File-Name": encodeURIComponent(file.name),
        },
        body: file,
      });
      if (state.disposed) return;

      state.busyUpload = false;
      patchCreateProjectDialogModel(ctx.settingsPresentation, { busyUpload: false });
      state.pendingAppendProjectId = null;
      state.pendingAppendRunNumber = null;
      if (els.importFileInput) els.importFileInput.value = "";
      if (els.appendFileInput) els.appendFileInput.value = "";

      await activateImportedProjectDetail(detail, "append");
    } catch (err) {
      if (!state.disposed) {
        core.showToast(err.message || core.t("Không thể nhập tệp sách."), "error");
      }
    } finally {
      if (!state.disposed) {
        state.busyUpload = false;
        patchCreateProjectDialogModel(ctx.settingsPresentation, { busyUpload: false });
        state.pendingAppendProjectId = null;
        state.pendingAppendRunNumber = null;
        if (els.importFileInput) els.importFileInput.value = "";
        if (els.appendFileInput) els.appendFileInput.value = "";
        notify();
        actions.renderVolumeAndChapters(state.projectDetail);
        actions.renderReaderHeader(state.projectDetail, actions.getSelectedChapter(state.projectDetail));
        actions.renderOutputPane(state.projectDetail);
      }
    }
  }

  return {
    stopPolling,
    getPollingDelayMs,
    schedulePolling,
    pollActiveProjectJob,
    refreshStatus,
    refreshProjects,
    loadVoices,
    loadRuns,
    loadProject,
    renderEmptyWorkspace,
    triggerAppendVolumePicker,
    activateImportedProjectDetail,
    uploadStoryFile,
  };
}
