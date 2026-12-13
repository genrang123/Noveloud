import {
  FROM_PHASE_ELIGIBLE_IDS,
  PHASE_ORDER,
  isReadOnlyDetail,
  isSourceUnconfirmedDetail,
  visiblePhaseOrder,
} from "./constants.js";
import {
  DEFAULT_PHASE_PANELS,
  derivePhasePanelsViewModel,
  derivePhaseProgressLabels,
  derivePhaseTabsViewModel,
} from "./presentation/index.js";

export function createPhasesModule(ctx) {
  const { state, els, actions, core, notify, workspacePresentation } = ctx;

  function buildPhaseScopeKey(detail) {
    if (!detail || !detail.id) return "";
    const runNum = Number.isInteger(detail.active_run_number) ? detail.active_run_number : 1;
    const volTag = detail.selected_volume_id === null || detail.selected_volume_id === undefined
      ? "all"
      : String(detail.selected_volume_id);
    const langTag = actions.getEditionLanguage(detail);
    return langTag ? `${detail.id}:${runNum}:${volTag}:${langTag}` : `${detail.id}:${runNum}:${volTag}`;
  }

  function classifyPhaseVisualStatus(phase) {
    if (!phase) return "pending";
    if (phase.state === "done") return "done";
    if (phase.state === "running") return "running";
    if (phase.state === "uncertain") return "uncertain";
    if (phase.state === "partial") return "partial";
    if (phase.state === "blocked") {
      const blockers = Array.isArray(phase.blockers) ? phase.blockers : [];
      const hasActionableBlocker = blockers.some(
        (b) => b && b.code !== "prerequisite_incomplete" && b.code !== "project_busy",
      );
      return hasActionableBlocker ? "blocked" : "pending";
    }
    return "pending";
  }

  function describePhaseBadge(phase, visualStatus) {
    const statusLabels = ctx.labels.PHASE_STATUS_LABELS;
    if (!phase) return statusLabels.pending;
    if (phase.state === "blocked" && visualStatus === "pending") {
      const blockers = Array.isArray(phase.blockers) ? phase.blockers : [];
      if (blockers.some((b) => b && b.code === "project_busy")) return core.t("Đang chờ nền");
      if (blockers.some((b) => b && b.code === "prerequisite_incomplete")) return core.t("Chờ bước trước");
    }
    return statusLabels[visualStatus] || statusLabels.pending;
  }

  function formatPhaseCountPair(phaseId, doneUnits, totalUnits) {
    const done = core.uiNumber(doneUnits);
    const total = core.uiNumber(totalUnits);
    const count = totalUnits;
    if (phaseId === "analyze" || phaseId === "translate" || phaseId === "synthesize_audio") {
      return core.t("{done}/{total} chương", { done, total, count });
    }
    if (phaseId === "assign_voices") {
      return core.t("{done}/{total} vai", { done, total, count });
    }
    if (phaseId === "merge_export") {
      return core.t("{done}/{total} tệp gộp", { done, total, count });
    }
    return core.t("{done}/{total} mục", { done, total, count });
  }

  function describePhaseCounts(phase, detail) {
    if (!phase) return "";
    const doneUnits = Number(phase.done_units || 0);
    const totalUnits = Number(phase.total_units || 0);
    const counts = formatPhaseCountPair(phase.id, doneUnits, totalUnits);
    const scopeText = detail ? core.describeScope(detail, detail.selected_volume_id) : "";
    return scopeText ? `${counts} · ${scopeText}` : counts;
  }

  function getPendingPauseForDetail(detail) {
    if (!detail || !detail.id) return null;
    const entry = state.pendingPauses.get(detail.id);
    if (!entry) return null;
    const job = detail.job || {};
    if (!job.active) return null;
    if (
      Number.isInteger(entry.runNumber) &&
      Number.isInteger(detail.active_run_number) &&
      entry.runNumber !== detail.active_run_number
    ) {
      return null;
    }
    const detailJobId = typeof job.job_id === "string" ? job.job_id : "";
    if (entry.jobId && detailJobId && entry.jobId !== detailJobId) {
      return null;
    }
    return entry;
  }

  function isJobPausing(detail) {
    if (!detail || !detail.job || !detail.job.active) return false;
    return detail.job.status === "pausing" || Boolean(getPendingPauseForDetail(detail));
  }

  function clearPendingPause(projectId, expectedEntry = null) {
    if (!projectId) return;
    const existing = state.pendingPauses.get(projectId);
    if (!existing) return;
    if (expectedEntry && existing !== expectedEntry) return;
    state.pendingPauses.delete(projectId);
  }

  function reconcilePendingPause(detail) {
    if (!detail || !detail.id) return;
    const entry = state.pendingPauses.get(detail.id);
    if (!entry) return;
    const job = detail.job || {};
    const detailJobId = typeof job.job_id === "string" ? job.job_id : "";
    const runMismatch = Boolean(
      Number.isInteger(entry.runNumber) &&
      Number.isInteger(detail.active_run_number) &&
      entry.runNumber !== detail.active_run_number,
    );
    const jobMismatch = Boolean(entry.jobId && detailJobId && entry.jobId !== detailJobId);
    if (!job.active || runMismatch || jobMismatch) {
      state.pendingPauses.delete(detail.id);
    }
  }

  function formatPausingStatusMessage(_detail) {
    return core.t("Đang chờ hoàn tất điểm an toàn để tạm dừng…");
  }

  function syncPrimaryActionDescribedBy(hasVisibleDescription) {
    if (!workspacePresentation) return;
    const nextValue = hasVisibleDescription ? "job-status-text" : undefined;
    workspacePresentation.setSlice("output", (prev) => ({
      ...prev,
      primary: Object.freeze({
        ...prev.primary,
        ariaDescribedBy: nextValue,
      }),
    }));
  }

  function describePhaseDetailText(phase, detail) {
    if (!phase) return core.t("Chưa có dữ liệu trạng thái cho bước này.");
    const job = (detail && detail.job) || {};
    const jobActive = Boolean(job.active);
    const firstBlocker = Array.isArray(phase.blockers) && phase.blockers[0] ? phase.blockers[0] : null;
    if (phase.state === "running" && jobActive && actions.jobAppliesToDetailScope(detail, job)) {
      if (isJobPausing(detail)) {
        return formatPausingStatusMessage(detail);
      }
      return job.message || core.t("Đang xử lý bước này…");
    }
    if (firstBlocker && firstBlocker.message) {
      return firstBlocker.message;
    }
    return "";
  }

  function setPhaseControlsInert(inert) {
    state.scopeTransitioning = Boolean(inert);
    notify();
    if (!inert) return;
    if (typeof actions.closeRerunConfirmDialog === "function") {
      actions.closeRerunConfirmDialog({ restoreFocus: false });
    }
    if (state.projectDetail) {
      renderSelectedPhasePanel(state.projectDetail);
      if (typeof actions.renderOutputPane === "function") {
        actions.renderOutputPane(state.projectDetail);
      }
    } else {
      syncPhaseWorkspaces(null, null);
    }
  }

  function pickInitialPhaseId(detail) {
    if (!detail || !Array.isArray(detail.phases) || detail.phases.length === 0) {
      return PHASE_ORDER[0];
    }
    const order = visiblePhaseOrder(detail);
    const byId = new Map(detail.phases.filter((p) => p && p.id).map((p) => [p.id, p]));
    const running = detail.phases.find((p) => p && p.state === "running" && order.includes(p.id));
    if (running) return running.id;
    const pendingRerunPhase =
      detail.pending_rerun &&
      typeof detail.pending_rerun === "object" &&
      typeof detail.pending_rerun.production_id === "string" &&
      detail.pending_rerun.production_id.trim() &&
      typeof detail.pending_rerun.phase === "string"
        ? detail.pending_rerun.phase.trim()
        : "";
    if (pendingRerunPhase && order.includes(pendingRerunPhase) && byId.has(pendingRerunPhase)) {
      return pendingRerunPhase;
    }
    if (detail.next_phase && order.includes(detail.next_phase)) {
      const nextEntry = byId.get(detail.next_phase);
      if (nextEntry && nextEntry.state !== "done") return detail.next_phase;
    }
    const firstIncomplete = order.find((id) => {
      const p = byId.get(id);
      return p && p.state !== "done";
    });
    if (firstIncomplete) return firstIncomplete;
    for (let i = order.length - 1; i >= 0; i -= 1) {
      if (byId.has(order[i])) return order[i];
    }
    return order[0];
  }

  function buildPhaseJobKey(detail) {
    const job = detail && detail.job ? detail.job : null;
    if (!job) return "";
    const id = typeof job.job_id === "string" ? job.job_id.trim() : "";
    if (id) return id;
    const started = typeof job.started_at === "string" ? job.started_at.trim() : "";
    if (started) return `started:${started}`;
    return "";
  }

  function getPhaseRunRecord(scopeKey, phaseId) {
    if (!scopeKey || !phaseId) return null;
    return state.phaseProgressRuns.get(`${scopeKey}|${phaseId}`) || null;
  }

  function hydrateProgressQuiet(prog, ratio) {
    if (!prog) return;
    const sakuga = core.sakugaApi();
    if (
      ratio >= 1 &&
      sakuga &&
      typeof sakuga.setProgressSnapshot === "function" &&
      sakuga.setProgressSnapshot(prog, ratio)
    ) {
      return;
    }
    if (typeof prog.set === "function") {
      prog.set(ratio, true);
    }
  }

  function resetPhaseProgressDisplay({ hide = true } = {}) {
    state.phaseProgressActiveKey = "";
    state.phaseProgressLastRatio = null;
    state.phaseProgressAwaitingDone = null;
    if (els.phaseProgress && typeof els.phaseProgress.reset === "function") {
      els.phaseProgress.reset();
    }
    if (hide && workspacePresentation) {
      workspacePresentation.setSlice("phases", (prev) => ({
        ...prev,
        progressWrapHidden: true,
      }));
    }
  }

  function observeAllPhaseRuns(detail, opts = {}) {
    if (!detail || !Array.isArray(detail.phases) || detail.phases.length === 0) return;
    const scopeKey = buildPhaseScopeKey(detail);
    const job = detail.job || {};
    const jobKey = buildPhaseJobKey(detail);
    const jobActive = Boolean(job.active);
    const startedPhase = opts && typeof opts.startedPhase === "string" ? opts.startedPhase : "";
    const startedPrevJobKey = opts && typeof opts.startedPrevJobKey === "string" ? opts.startedPrevJobKey : "";

    for (const p of detail.phases) {
      if (!p || !PHASE_ORDER.includes(p.id)) continue;
      const key = `${scopeKey}|${p.id}`;
      const total = Math.max(0, Number(p.total_units) || 0);
      const done = Math.max(0, Number(p.done_units) || 0);
      let rec = state.phaseProgressRuns.get(key) || null;

      if (p.state === "running") {
        const runJobKey = jobKey || `running:${scopeKey}:${p.id}`;
        if (!rec || rec.jobKey !== runJobKey || !rec.observedRunning) {
          rec = {
            jobKey: runJobKey,
            observedRunning: true,
            startedAtFullUnits: total > 0 && done >= total,
            maxRunningRatio: 0,
            terminalDone: false,
            visualLanded: false,
            autoFollowConsumed: false,
          };
          state.phaseProgressRuns.set(key, rec);
        } else if (rec.startedAtFullUnits && total > 0 && done < total) {
          rec.startedAtFullUnits = false;
        }
      } else if (p.state === "done") {
        if (
          startedPhase === p.id &&
          actions.jobAppliesToDetailScope(detail, job) &&
          jobKey &&
          jobKey !== startedPrevJobKey &&
          (!rec || rec.jobKey !== jobKey)
        ) {
          rec = {
            jobKey,
            observedRunning: true,
            startedAtFullUnits: false,
            maxRunningRatio: 0,
            terminalDone: true,
            visualLanded: state.selectedPhaseId !== p.id,
            autoFollowConsumed: false,
          };
          state.phaseProgressRuns.set(key, rec);
        } else if (rec && rec.observedRunning && !rec.terminalDone) {
          const sameOrCompleted = Boolean(
            (rec.jobKey && jobKey && rec.jobKey === jobKey) ||
            !jobActive ||
            (jobActive && (!actions.jobAppliesToDetailScope(detail, job) || job.phase !== p.id)),
          );
          if (sameOrCompleted) {
            rec.terminalDone = true;
            if (state.selectedPhaseId !== p.id) {
              rec.visualLanded = true;
            }
          }
        }
      } else if (rec && rec.observedRunning && !rec.terminalDone && !jobActive) {
        state.phaseProgressRuns.delete(key);
      }
    }
  }

  function computeLiveRunningRatio(phase, rec, detail) {
    if (!phase) return 0;
    const total = Math.max(0, Number(phase.total_units) || 0);
    const done = Math.max(0, Number(phase.done_units) || 0);
    const job = detail && detail.job ? detail.job : {};
    let ratio = 0;

    if (rec && rec.startedAtFullUnits) {
      if (actions.jobAppliesToDetailScope(detail, job)) {
        const exactScope = actions.jobMatchesDetailExactScope(detail, job);
        const progTotal = exactScope ? Math.max(0, Number(job.progress_total) || 0) : 0;
        const progDone = exactScope ? Math.max(0, Number(job.progress_done) || 0) : 0;
        const rawChanged = Array.isArray(job.changed_chapter_ids) ? job.changed_chapter_ids : [];
        const chapters = Array.isArray(detail && detail.chapters) ? detail.chapters : [];
        const scopedChapterIds = new Set(
          chapters
            .filter((c) => c && Number.isInteger(c.id))
            .map((c) => c.id),
        );
        const changedLen = scopedChapterIds.size > 0
          ? rawChanged.filter((cid) => scopedChapterIds.has(cid)).length
          : (exactScope ? rawChanged.length : 0);
        const isChapterPhase = phase.id === "analyze" || phase.id === "translate" || phase.id === "synthesize_audio";
        if (exactScope && progTotal > 0 && progDone > 0 && progDone < progTotal) {
          ratio = progDone / progTotal;
        } else if (isChapterPhase && total > 0 && changedLen > 0 && changedLen < total) {
          ratio = changedLen / total;
        } else {
          ratio = 0;
        }
      } else {
        ratio = 0;
      }
    } else if (total > 0 && done < total) {
      ratio = done / total;
    } else if (rec) {
      ratio = rec.maxRunningRatio;
    }

    const bounded = Math.max(rec ? rec.maxRunningRatio : 0, Math.min(0.999, Math.max(0, ratio)));
    if (rec) rec.maxRunningRatio = bounded;
    return bounded;
  }

  function isPhaseVisuallyLandedOrHistoricalDone(scopeKey, phaseId, phase) {
    if (!phase || phase.state !== "done") return false;
    const total = Math.max(0, Number(phase.total_units) || 0);
    const done = Math.max(0, Number(phase.done_units) || 0);
    if (total <= 0 || done < total) return false;
    const awaiting = state.phaseProgressAwaitingDone;
    if (awaiting && awaiting.scopeKey === scopeKey && awaiting.phaseId === phaseId) {
      return false;
    }
    const rec = getPhaseRunRecord(scopeKey, phaseId);
    if (!rec || !rec.observedRunning) {
      return true;
    }
    return Boolean(rec.visualLanded);
  }

  function syncPhaseProgress(detail, opts = {}) {
    if (!detail || !Array.isArray(detail.phases) || detail.phases.length === 0) {
      resetPhaseProgressDisplay({ hide: true });
      return;
    }
    observeAllPhaseRuns(detail, opts);

    const phaseId = PHASE_ORDER.includes(state.selectedPhaseId) ? state.selectedPhaseId : PHASE_ORDER[0];
    const phase = detail.phases.find((p) => p && p.id === phaseId) || null;
    const scopeKey = buildPhaseScopeKey(detail);
    const progLabels = derivePhaseProgressLabels(phaseId, { t: core.t, labels: ctx.labels }, detail);

    if (workspacePresentation) {
      workspacePresentation.setSlice("phases", (prev) => ({
        ...prev,
        progressWrapHidden: false,
        progressLabel: progLabels.progressLabel,
        progressDoneLabel: progLabels.progressDoneLabel,
      }));
    }

    const prog = els.phaseProgress;
    if (!prog) return;

    const rec = getPhaseRunRecord(scopeKey, phaseId);
    const displayKey = `${scopeKey}|${phaseId}|${rec ? rec.jobKey : "rest"}`;
    const displayChanged = displayKey !== state.phaseProgressActiveKey;
    if (displayChanged) {
      state.phaseProgressActiveKey = displayKey;
      state.phaseProgressLastRatio = null;
      state.phaseProgressAwaitingDone = null;
      if (typeof prog.reset === "function") {
        prog.reset();
      }
    }

    if (phase && phase.state === "running") {
      const ratio = computeLiveRunningRatio(phase, rec, detail);
      state.phaseProgressAwaitingDone = null;
      if (state.phaseProgressLastRatio === null) {
        state.phaseProgressLastRatio = ratio;
        if (ratio > 0 && typeof prog.set === "function") {
          prog.set(ratio);
        }
      } else if (Math.abs(ratio - state.phaseProgressLastRatio) > 0.0001) {
        state.phaseProgressLastRatio = ratio;
        if (typeof prog.set === "function") {
          prog.set(ratio);
        }
      }
      return;
    }

    if (phase && phase.state === "done") {
      const liveCompletion = Boolean(rec && rec.observedRunning && rec.terminalDone && !rec.visualLanded);
      if (liveCompletion) {
        state.phaseProgressAwaitingDone = { scopeKey, phaseId, jobKey: rec.jobKey };
        if (state.phaseProgressLastRatio !== 1) {
          state.phaseProgressLastRatio = 1;
          if (typeof prog.set === "function") {
            prog.set(1);
          }
        }
      } else {
        state.phaseProgressAwaitingDone = null;
        if (displayChanged || state.phaseProgressLastRatio !== 1) {
          state.phaseProgressLastRatio = 1;
          hydrateProgressQuiet(prog, 1);
        }
      }
      return;
    }

    state.phaseProgressAwaitingDone = null;
    const total = phase ? Math.max(0, Number(phase.total_units) || 0) : 0;
    const done = phase ? Math.max(0, Number(phase.done_units) || 0) : 0;
    const restingRatio = total > 0 ? Math.max(0, Math.min(0.999, done / total)) : 0;
    if (displayChanged || state.phaseProgressLastRatio === null || Math.abs(restingRatio - state.phaseProgressLastRatio) > 0.0001) {
      state.phaseProgressLastRatio = restingRatio;
      hydrateProgressQuiet(prog, restingRatio);
    }
  }

  function syncPhaseWorkspaces(detailArg, chapterArg) {
    const detail = detailArg !== undefined ? detailArg : state.projectDetail;
    const chapter = chapterArg !== undefined ? chapterArg : actions.getSelectedChapter(detail);
    const hasValidPhases = Boolean(
      detail &&
      Array.isArray(detail.phases) &&
      detail.phases.length > 0 &&
      !state.scopeTransitioning,
    );
    const scopeKey = hasValidPhases ? buildPhaseScopeKey(detail) : "";
    const activePhaseId = hasValidPhases && PHASE_ORDER.includes(state.selectedPhaseId)
      ? state.selectedPhaseId
      : "";
    const assignPhase = hasValidPhases
      ? (detail.phases.find((p) => p && p.id === "assign_voices") || null)
      : null;

    const translationActive = Boolean(hasValidPhases && activePhaseId === "translate");
    const voicesActive = Boolean(
      hasValidPhases &&
      activePhaseId === "assign_voices" &&
      isPhaseVisuallyLandedOrHistoricalDone(scopeKey, "assign_voices", assignPhase),
    );

    const translationMod = core.translationApi();
    const voicesMod = core.voicesApi();
    const canSyncTranslation = Boolean(translationMod && typeof translationMod.sync === "function");
    const canSyncVoices = Boolean(voicesMod && typeof voicesMod.sync === "function");

    const translationShown = Boolean(translationActive && canSyncTranslation);
    const voicesShown = Boolean(voicesActive && canSyncVoices);

    if (workspacePresentation) {
      workspacePresentation.setSlice("phases", (prev) => ({
        ...prev,
        specialtyPhaseActive: Boolean(translationShown || voicesShown),
        translationViewHidden: !translationShown,
        voicesViewHidden: !voicesShown,
      }));
    }

    if (canSyncTranslation) {
      try {
        translationMod.sync({
          host: els.phaseTranslationView,
          active: translationActive,
          detail: hasValidPhases ? detail : null,
          chapter: hasValidPhases ? chapter : null,
          apiRequest: actions.apiRequest,
          showToast: core.showToast,
          onSentenceMutated: actions.handleSentenceMutated,
        });
      } catch (_err) {
        // Keep Studio orchestration resilient if translation view throws.
      }
    }

    if (canSyncVoices) {
      try {
        voicesMod.sync({
          host: els.phaseVoicesView,
          active: voicesActive,
          detail: hasValidPhases ? detail : null,
          voices: hasValidPhases ? state.voicesData : null,
          openVoiceDialog: actions.openVoiceDialog,
          apiRequest: actions.apiRequest,
          showToast: core.showToast,
          ttsInstall: actions.ttsInstallBridge,
          onRequestSingleVoice: actions.requestSingleVoiceAssignment,
          onChangeEditionEngine: actions.handleEditionEngineChange,
        });
      } catch (_err) {
        // Keep Studio orchestration resilient if voices view throws.
      }
    }
    actions.renderPhaseAssignVoicesTtsInstall();
  }

  function resolveAutoFollowTarget(detail, completedPhaseId) {
    if (!detail || !Array.isArray(detail.phases)) return null;
    const order = visiblePhaseOrder(detail);
    const curIdx = order.indexOf(completedPhaseId);
    if (curIdx < 0 || curIdx >= order.length - 1) return null;
    const job = detail.job || {};
    const jobInScope = actions.jobAppliesToDetailScope(detail, job);
    if (job.active && jobInScope && order.includes(job.phase)) {
      const liveIdx = order.indexOf(job.phase);
      if (liveIdx > curIdx) return job.phase;
    }
    if (jobInScope && (job.active || job.mode === "continue")) {
      if (detail.next_phase && order.includes(detail.next_phase)) {
        const nextIdx = order.indexOf(detail.next_phase);
        if (nextIdx > curIdx) return detail.next_phase;
      }
      if (job.active) {
        return order[curIdx + 1] || null;
      }
      if (job.mode === "continue" && job.status === "completed") {
        const allDone = detail.phases.every((p) => p && p.state === "done");
        if (allDone && completedPhaseId !== order[order.length - 1]) {
          return order[order.length - 1];
        }
      }
    }
    return null;
  }

  function handlePhaseProgressDone() {
    const awaiting = state.phaseProgressAwaitingDone;
    state.phaseProgressAwaitingDone = null;
    if (!awaiting) return;

    const detail = state.projectDetail;
    if (!detail || state.scopeTransitioning) return;
    const scopeKey = buildPhaseScopeKey(detail);
    if (scopeKey !== awaiting.scopeKey) return;

    const rec = getPhaseRunRecord(scopeKey, awaiting.phaseId);
    if (!rec || rec.jobKey !== awaiting.jobKey || rec.visualLanded) return;
    rec.visualLanded = true;

    if (state.selectedPhaseId !== awaiting.phaseId) return;

    syncPhaseWorkspaces(detail, actions.getSelectedChapter(detail));

    const autoEnabled = Boolean(core.isPhaseAutoEnabled());

    if (autoEnabled && !state.phaseManualTabSelection && !rec.autoFollowConsumed) {
      const nextPhaseId = resolveAutoFollowTarget(detail, awaiting.phaseId);
      if (nextPhaseId && nextPhaseId !== state.selectedPhaseId) {
        rec.autoFollowConsumed = true;
        state.selectedPhaseId = nextPhaseId;
        notify();
        const nextIdx = visiblePhaseOrder(detail).indexOf(nextPhaseId);
        if (workspacePresentation && nextIdx >= 0) {
          workspacePresentation.setSlice("phases", (prev) => ({
            ...prev,
            selectedPhaseId: nextPhaseId,
            selectedIndex: nextIdx,
            selectionSyncToken: (prev.selectionSyncToken || 0) + 1,
          }));
        }
        renderSelectedPhasePanel(detail);
        actions.renderOutputPane(detail);
      }
    }
  }

  function clearPhaseStripAndPanels() {
    state.phaseScopeKey = "";
    state.selectedPhaseId = PHASE_ORDER[0];
    state.phaseManualTabSelection = false;
    resetPhaseProgressDisplay({ hide: true });
    if (workspacePresentation) {
      workspacePresentation.setSlice("phases", (prev) => ({
        ...prev,
        stripRowHidden: true,
        selectedIndex: 0,
        selectedPhaseId: PHASE_ORDER[0],
        panels: DEFAULT_PHASE_PANELS,
        progressWrapHidden: true,
        specialtyPhaseActive: false,
        translationViewHidden: true,
        voicesViewHidden: true,
      }));
    }
    syncPhaseWorkspaces(null, null);
  }

  function syncPhaseTabButtons(detail) {
    if (!workspacePresentation) return;
    const vm = derivePhaseTabsViewModel(
      {
        detail,
        classifyPhaseVisualStatus,
        describePhaseBadge,
      },
      { t: core.t, uiNumber: core.uiNumber, labels: ctx.labels },
    );
    workspacePresentation.setSlice("phases", (prev) => ({
      ...prev,
      stripLabel: vm.stripLabel,
      tabs: vm.tabs,
    }));
  }

  function isPhaseControlInert() {
    return Boolean(
      state.scopeTransitioning ||
      state.busyUpload ||
      state.deleteBusy ||
      state.primaryRequestBusy ||
      state.phaseRerunRequestBusy ||
      state.chapterInclusionBusy ||
      state.editionBusy,
    );
  }

  function hasIncludedChaptersInDetail(phase, detail) {
    return detail && detail.stats
      ? Number(detail.stats.included_chapters) > 0
      : (Number(phase && phase.total_units) || 0) > 0;
  }

  function isOriginalDetail(detail) {
    if (!detail) return false;
    if (visiblePhaseOrder(detail).length < PHASE_ORDER.length) return true;
    const edition = actions.getDetailEdition(detail);
    return Boolean(edition && actions.isOriginalReadingEdition(edition));
  }

  function resolvePhaseRerunAction(phase, detail, pid, headingText) {
    const inert = isPhaseControlInert();
    const jobActive = Boolean(detail && detail.job && detail.job.active);
    const supportsPipeline = Boolean(detail && detail.supports_pipeline);
    const readOnly = isReadOnlyDetail(detail);
    const sourceUnconfirmed = isSourceUnconfirmedDetail(detail);
    const originalTranslate = pid === "translate" && isOriginalDetail(detail);
    const hasIncludedChapters = hasIncludedChaptersInDetail(phase, detail);
    const hasRerunnableData = Boolean(
      phase &&
      (phase.state === "done" || (phase.state === "partial" && (Number(phase.done_units) || 0) > 0)),
    );
    const hasBlockingState = Boolean(
      !phase ||
      phase.state === "blocked" ||
      phase.state === "running" ||
      phase.state === "pending" ||
      phase.state === "uncertain" ||
      (Array.isArray(phase.blockers) && phase.blockers.length > 0),
    );
    const missingChapterAudioForMerge = Boolean(
      pid === "merge_export" &&
      detail &&
      detail.stats &&
      Number(detail.stats.merged_only_chapters) > 0,
    );
    const disabled = Boolean(
      inert ||
      !detail ||
      !supportsPipeline ||
      readOnly ||
      sourceUnconfirmed ||
      originalTranslate ||
      jobActive ||
      !hasIncludedChapters ||
      !hasRerunnableData ||
      hasBlockingState ||
      missingChapterAudioForMerge,
    );
    const baseTitle = core.t("Chỉ chạy lại bước này");
    const title = missingChapterAudioForMerge
      ? core.t("{title} (cần tạo lại MP3 từng chương trước)", { title: baseTitle })
      : (readOnly
        ? core.t("{title} (chế độ chỉ đọc)", { title: baseTitle })
        : (pid === "assign_voices" && actions.isMultiVolumeProject(detail, state.voicesData)
          ? core.t("{title} (giữ nguyên giọng đã gán ở các tập trước, chỉ gán vai mới)", { title: baseTitle })
          : baseTitle));
    return { label: `${baseTitle} (${headingText})`, text: baseTitle, title, disabled };
  }

  function resolvePhaseFromHereAction(phase, detail, pid, headingText) {
    if (!FROM_PHASE_ELIGIBLE_IDS.includes(pid)) return null;
    if (pid === "translate" && isOriginalDetail(detail)) return null;

    const text = core.t("Chạy lại từ bước này");
    const ariaLabel = core.t("Chạy lại từ bước này ({heading} → ghép audio)", { heading: headingText });
    const readOnly = isReadOnlyDetail(detail);
    const { disabled } = resolvePhaseRerunAction(phase, detail, pid, headingText);
    const title = readOnly
      ? core.t("Chạy lại từ bước này (chế độ chỉ đọc)")
      : core.t("Chạy lại từ {heading} qua các bước còn lại đến ghép audio.", { heading: headingText });
    return { text, ariaLabel, title, disabled };
  }

  async function handlePhaseRerunClick(pid, scopeKey, event) {
    const rerunBtn = event && event.currentTarget ? event.currentTarget : null;
    if ((rerunBtn && rerunBtn.disabled) || state.phaseRerunRequestBusy) return;
    if (isPhaseControlInert()) return;
    const live = state.projectDetail;
    if (!live || buildPhaseScopeKey(live) !== scopeKey) return;
    if (state.selectedProjectId && state.selectedProjectId !== live.id) return;
    if (state.selectedVolumeId !== undefined && state.selectedVolumeId !== live.selected_volume_id) return;
    const livePhase = Array.isArray(live.phases) ? live.phases.find((p) => p && p.id === pid) || null : null;
    const liveHeading = ctx.labels.PHASE_PANEL_LABELS[pid] || (livePhase && livePhase.label) || ctx.labels.PHASE_SHORT_LABELS[pid] || pid;
    if (resolvePhaseRerunAction(livePhase, live, pid, liveHeading).disabled) return;
    state.phaseRerunRequestBusy = true;
    if (state.projectDetail) {
      renderSelectedPhasePanel(state.projectDetail);
      if (typeof actions.renderOutputPane === "function") {
        actions.renderOutputPane(state.projectDetail);
      }
    }
    try {
      await actions.startStudioRun({
        detail: live,
        mode: "single",
        phase: pid,
        rerun: true,
        voiceStrategy: els.phaseVoiceStrategy ? els.phaseVoiceStrategy.value : "ai",
      });
    } finally {
      if (!state.disposed) {
        state.phaseRerunRequestBusy = false;
        if (state.projectDetail) {
          renderSelectedPhasePanel(state.projectDetail);
          if (typeof actions.renderOutputPane === "function") {
            actions.renderOutputPane(state.projectDetail);
          }
        }
      }
    }
  }

  function handlePhaseFromHereClick(pid, scopeKey, event) {
    const btn = event && event.currentTarget ? event.currentTarget : null;
    if ((btn && btn.disabled) || state.phaseRerunRequestBusy) return;
    if (isPhaseControlInert()) return;
    const live = state.projectDetail;
    if (!live || buildPhaseScopeKey(live) !== scopeKey) return;
    if (state.selectedProjectId && state.selectedProjectId !== live.id) return;
    if (state.selectedVolumeId !== undefined && state.selectedVolumeId !== live.selected_volume_id) return;
    const livePhase = Array.isArray(live.phases) ? live.phases.find((p) => p && p.id === pid) || null : null;
    const order = visiblePhaseOrder(live);
    const liveHeading = order.length === PHASE_ORDER.length
      ? (ctx.labels.PHASE_PANEL_LABELS[pid] || (livePhase && livePhase.label) || ctx.labels.PHASE_SHORT_LABELS[pid] || pid)
      : `${order.indexOf(pid) + 1}. ${ctx.labels.PHASE_SHORT_LABELS[pid] || pid}`;
    const action = resolvePhaseFromHereAction(livePhase, live, pid, liveHeading);
    if (!action || action.disabled) return;
    actions.openRerunConfirmDialog({
      kind: "from_phase",
      detail: live,
      phase: pid,
      opener: btn,
    });
  }

  function renderSelectedPhasePanel(detail, opts = {}) {
    if (!detail || !Array.isArray(detail.phases) || detail.phases.length === 0) {
      clearPhaseStripAndPanels();
      return;
    }
    const activeId = PHASE_ORDER.includes(state.selectedPhaseId) ? state.selectedPhaseId : PHASE_ORDER[0];
    const panels = derivePhasePanelsViewModel(
      {
        detail,
        selectedPhaseId: activeId,
        buildPhaseScopeKey,
        classifyPhaseVisualStatus,
        describePhaseBadge,
        describePhaseCounts,
        describePhaseDetailText,
        resolvePhaseRerunAction,
        onRerunPhase: handlePhaseRerunClick,
        resolvePhaseFromHereAction,
        onRerunFromPhase: handlePhaseFromHereClick,
      },
      { t: core.t, uiNumber: core.uiNumber, labels: ctx.labels },
    );

    if (workspacePresentation) {
      workspacePresentation.setSlice("phases", (prev) => ({
        ...prev,
        selectedPhaseId: activeId,
        selectedIndex: Math.max(0, visiblePhaseOrder(detail).indexOf(activeId)),
        panels,
      }));
    }

    syncPhaseProgress(detail, opts);
    syncPhaseWorkspaces(detail, opts && opts.chapter !== undefined ? opts.chapter : actions.getSelectedChapter(detail));
    if (typeof ctx.notifyIfChanged === "function") ctx.notifyIfChanged();
  }

  return {
    buildPhaseScopeKey,
    classifyPhaseVisualStatus,
    describePhaseBadge,
    formatPhaseCountPair,
    describePhaseCounts,
    getPendingPauseForDetail,
    isJobPausing,
    clearPendingPause,
    reconcilePendingPause,
    formatPausingStatusMessage,
    syncPrimaryActionDescribedBy,
    describePhaseDetailText,
    setPhaseControlsInert,
    pickInitialPhaseId,
    buildPhaseJobKey,
    getPhaseRunRecord,
    hydrateProgressQuiet,
    resetPhaseProgressDisplay,
    observeAllPhaseRuns,
    computeLiveRunningRatio,
    isPhaseVisuallyLandedOrHistoricalDone,
    syncPhaseProgress,
    syncPhaseWorkspaces,
    resolveAutoFollowTarget,
    handlePhaseProgressDone,
    clearPhaseStripAndPanels,
    syncPhaseTabButtons,
    resolvePhaseRerunAction,
    resolvePhaseFromHereAction,
    handlePhaseRerunClick,
    handlePhaseFromHereClick,
    renderSelectedPhasePanel,
  };
}
