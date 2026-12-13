import {
  isReadOnlyDetail,
  isSourceUnconfirmedDetail,
  visiblePhaseOrder,
} from "./constants.js";
import { voiceSupportsLanguage } from "../../i18n/languages.js";
import {
  deriveAudioFolderViewModel,
  deriveJobStatusViewModel,
  deriveMergedActionsViewModel,
  derivePreviousExportViewModel,
  deriveRunsPickerViewModel,
  deriveSidebarEditionEngineViewModel,
  deriveSidebarVoicesViewModel,
  deriveVoicesHeading,
} from "./presentation/index.js";

export function createOutputModule(ctx) {
  const { services, state, els, actions, core, dialogOpeners, notify, workspacePresentation } = ctx;

  function getHeadFetchImpl() {
    if (services && typeof services.fetch === "function") return services.fetch;
    const win = core.getWin();
    if (win && typeof win.fetch === "function") return win.fetch.bind(win);
    return typeof fetch === "function" ? fetch : null;
  }

  function inspectNextPhaseBlocker(detail) {
    if (!detail || !Array.isArray(detail.phases)) return null;
    const nextId = detail.next_phase;
    if (!nextId) return null;
    const phase = detail.phases.find((p) => p.id === nextId);
    if (!phase || !Array.isArray(phase.blockers) || phase.blockers.length === 0) return null;
    return { phase, blocker: phase.blockers[0] };
  }

  function getEffectiveVoiceStrategy() {
    return (els.phaseVoiceStrategy && els.phaseVoiceStrategy.value) || "ai";
  }

  function phaseMayIncurAiCost(phase, voiceStrategy) {
    if (!phase || phase.state === "done") return false;
    if (phase.id === "assign_voices") return voiceStrategy === "ai";
    if (phase.id === "synthesize_audio" || phase.id === "merge_export") return false;
    return Boolean(phase.may_incur_ai_cost);
  }

  function findNextIncompletePhase(detail) {
    if (!detail || !Array.isArray(detail.phases) || detail.phases.length === 0) return null;
    if (detail.next_phase) {
      const match = detail.phases.find((p) => p && p.id === detail.next_phase);
      if (match && match.state !== "done") return match;
    }
    return detail.phases.find((p) => p && p.state !== "done") || null;
  }

  function resolvePrimaryOutputAction(detail) {
    const autoOn = core.isPhaseAutoEnabled();
    const inert = Boolean(state.busyUpload || state.primaryRequestBusy);
    if (!detail) {
      return {
        kind: "none",
        label: core.t("Bắt đầu"),
        desc: autoOn
          ? core.t("Chọn hoặc tạo dự án để sản xuất sách nói.")
          : core.t("Chọn hoặc tạo dự án để chạy từng bước một."),
        disabled: true,
        pauseMode: false,
        targetPhase: null,
        advanceTabToPhaseId: null,
        blocker: null,
        mode: autoOn ? "continue" : "single",
      };
    }

    const job = detail.job || {};
    const jobActive = Boolean(job.active);
    const jobInScope = actions.jobAppliesToDetailScope(detail, job);
    if (jobActive) {
      const pausing = actions.isJobPausing(detail);
      const activeLabel = job.phase ? (ctx.labels.PHASE_SHORT_LABELS[job.phase] || job.phase) : "";
      const hasForeignVol = Boolean(
        !jobInScope &&
        !actions.isSingleVolumeProject(detail) &&
        Number.isInteger(job.volume_id),
      );
      let desc;
      if (pausing) {
        desc = actions.formatPausingStatusMessage(detail);
      } else if (activeLabel && hasForeignVol) {
        desc = core.t("Đang chạy bước {label} ở Tập {volume}…", { label: activeLabel, volume: job.volume_id });
      } else if (activeLabel) {
        desc = core.t("Đang chạy bước {label}…", { label: activeLabel });
      } else if (hasForeignVol) {
        desc = core.t("Đang xử lý nền ở Tập {volume}…", { volume: job.volume_id });
      } else {
        desc = core.t("Đang xử lý nền…");
      }
      return {
        kind: "pause",
        label: pausing ? core.t("Đang tạm dừng…") : core.t("Tạm dừng"),
        desc,
        disabled: pausing || inert,
        pauseMode: true,
        targetPhase: null,
        advanceTabToPhaseId: null,
        blocker: null,
        mode: job.mode === "single" ? "single" : "continue",
      };
    }

    const edition = actions.getDetailEdition(detail);
    if (edition && (edition.source_confirmed === false || edition.source_confirmation_required === true)) {
      return {
        kind: "blocked",
        label: core.t("Bắt đầu"),
        desc: core.t("Hãy xác nhận ngôn ngữ gốc của tập trước khi bắt đầu."),
        disabled: true,
        pauseMode: false,
        targetPhase: null,
        advanceTabToPhaseId: null,
        blocker: { code: "source_language_unconfirmed", message: core.t("Hãy xác nhận ngôn ngữ gốc của tập trước khi bắt đầu.") },
        mode: autoOn ? "continue" : "single",
      };
    }

    const order = visiblePhaseOrder(detail);
    const phases = (Array.isArray(detail.phases) ? detail.phases : []).filter((phase) => order.includes(phase?.id));
    if (!detail.supports_pipeline || phases.length === 0) {
      const firstPhase = phases[0] || null;
      const firstBlocker = firstPhase && Array.isArray(firstPhase.blockers) ? firstPhase.blockers[0] : null;
      return {
        kind: "unsupported",
        label: core.t("Bắt đầu"),
        desc: (firstBlocker && firstBlocker.message) || core.t("Dự án chưa hỗ trợ tạo sách nói trong Studio."),
        disabled: true,
        pauseMode: false,
        targetPhase: firstPhase,
        advanceTabToPhaseId: null,
        blocker: firstBlocker || null,
        mode: autoOn ? "continue" : "single",
      };
    }

    const completedText = order.length === 4 ? core.t("Đã hoàn tất bản audio nguyên tác.") : core.t("Đã hoàn tất cả 5 bước trong phạm vi hiện tại.");
    if (isReadOnlyDetail(detail)) {
      return {
        kind: "blocked",
        label: core.t("Chế độ chỉ đọc"),
        desc: core.t("Dự án hoặc phiên bản này đang ở chế độ chỉ đọc."),
        disabled: true,
        pauseMode: false,
        targetPhase: null,
        advanceTabToPhaseId: null,
        blocker: { code: "read_only", message: core.t("Dự án hoặc phiên bản này đang ở chế độ chỉ đọc.") },
        mode: autoOn ? "continue" : "single",
      };
    }

    const pendingRerun =
      detail.pending_rerun &&
      typeof detail.pending_rerun === "object" &&
      typeof detail.pending_rerun.production_id === "string" &&
      detail.pending_rerun.production_id.trim()
        ? detail.pending_rerun
        : null;
    if (pendingRerun) {
      const productionId = pendingRerun.production_id.trim();
      const interruptedPhaseId = typeof pendingRerun.phase === "string" ? pendingRerun.phase.trim() : "";
      const interruptedPhase =
        phases.find((p) => p && p.id === interruptedPhaseId) ||
        (Array.isArray(detail.phases) ? detail.phases.find((p) => p && p.id === interruptedPhaseId) : null) ||
        null;
      const interruptedBlocker =
        interruptedPhase && Array.isArray(interruptedPhase.blockers) && interruptedPhase.blockers[0]
          ? interruptedPhase.blockers[0]
          : null;
      const interruptedShort = interruptedPhaseId
        ? (ctx.labels.PHASE_SHORT_LABELS[interruptedPhaseId] || (interruptedPhase && interruptedPhase.label) || interruptedPhaseId)
        : "";
      const interruptedIdx = interruptedPhaseId && order.includes(interruptedPhaseId) ? order.indexOf(interruptedPhaseId) + 1 : 0;
      const interruptedTag = interruptedShort
        ? (interruptedIdx > 0
          ? core.t("bước {index}. {label}", { index: interruptedIdx, label: interruptedShort })
          : interruptedShort)
        : "";

      if (
        interruptedBlocker &&
        interruptedBlocker.code === "dialogue_narrator_speaker" &&
        interruptedBlocker.chapter_id &&
        interruptedPhaseId !== "analyze" &&
        pendingRerun.mode !== "rerun_all"
      ) {
        return {
          kind: "repair",
          label: core.t("Sửa người nói"),
          desc: interruptedBlocker.message || core.t("Cần sửa người nói trước khi tiếp tục {step}.", { step: interruptedTag || interruptedPhaseId }),
          disabled: inert,
          pauseMode: false,
          targetPhase: interruptedPhase,
          advanceTabToPhaseId: null,
          blocker: interruptedBlocker,
          mode: "single",
        };
      }

      if (interruptedBlocker && interruptedBlocker.settings_tab) {
        return {
          kind: "settings",
          label: interruptedBlocker.label || core.t("Mở Cài đặt"),
          desc: interruptedBlocker.message || core.t("Thiếu cấu hình để chạy {step}.", { step: interruptedTag || interruptedPhaseId }),
          disabled: Boolean(state.busyUpload),
          pauseMode: false,
          targetPhase: interruptedPhase,
          advanceTabToPhaseId: null,
          blocker: interruptedBlocker,
          mode: "continue",
        };
      }

      const isUncertainResume = Boolean(
        (interruptedPhase && interruptedPhase.state === "uncertain") ||
        (jobInScope && job.status === "uncertain") ||
        job.status === "uncertain",
      );
      let resumeDesc;
      if (pendingRerun.mode === "single" && interruptedTag) {
        resumeDesc = core.t("Tiếp tục chạy lại riêng {step}.", { step: interruptedTag });
      } else if (pendingRerun.mode === "from_phase" && interruptedTag) {
        resumeDesc = core.t("Tiếp tục chạy lại từ {step} tới bước ghép.", { step: interruptedTag });
      } else if (pendingRerun.mode === "rerun_all" && interruptedTag) {
        resumeDesc = core.t("Tiếp tục chạy lại toàn bộ từ {step} đến khi ghép MP3.", { step: interruptedTag });
      } else {
        resumeDesc = core.t("Tiếp tục lần chạy lại đang tạm dừng.");
      }

      return {
        kind: isUncertainResume ? "retry" : "run",
        label: core.t("Tiếp tục"),
        desc: resumeDesc,
        disabled: inert,
        pauseMode: false,
        targetPhase: interruptedPhase,
        advanceTabToPhaseId: null,
        blocker: isUncertainResume ? interruptedBlocker : null,
        mode: "continue",
        resumeProductionId: productionId,
        pendingRerunMode: pendingRerun.mode || "",
        pendingRerunPhase: interruptedPhaseId || null,
      };
    }

    const allDone = phases.every((p) => p && p.state === "done");
    if (allDone) {
      return {
        kind: "completed",
        label: core.t("Đã hoàn tất"),
        desc: completedText,
        disabled: true,
        pauseMode: false,
        targetPhase: null,
        advanceTabToPhaseId: null,
        blocker: null,
        mode: autoOn ? "continue" : "single",
      };
    }

    const hasProgress = Boolean(
      phases.some((p) => p && (p.state === "done" || p.state === "partial" || Number(p.done_units || 0) > 0))
      || (jobInScope && job.status === "paused"),
    );
    const defaultActionLabel = hasProgress ? core.t("Tiếp tục") : core.t("Bắt đầu");
    const voiceStrategy = getEffectiveVoiceStrategy();
    const nextPhase = findNextIncompletePhase(detail);

    let targetPhase = nextPhase;
    let advanceTabToPhaseId = null;
    let selectedDoneIndex = null;

    if (!autoOn) {
      const selectedId = order.includes(state.selectedPhaseId)
        ? state.selectedPhaseId
        : (nextPhase ? nextPhase.id : order[0]);
      const selectedPhase = phases.find((p) => p && p.id === selectedId) || nextPhase;
      if (selectedPhase && selectedPhase.state === "done") {
        targetPhase = nextPhase;
        advanceTabToPhaseId = nextPhase ? nextPhase.id : null;
        selectedDoneIndex = order.indexOf(selectedPhase.id) + 1;
      } else {
        targetPhase = selectedPhase;
      }
    }

    if (!targetPhase) {
      return {
        kind: "completed",
        label: core.t("Đã hoàn tất"),
        desc: completedText,
        disabled: true,
        pauseMode: false,
        targetPhase: null,
        advanceTabToPhaseId: null,
        blocker: null,
        mode: autoOn ? "continue" : "single",
      };
    }

    const firstBlocker = Array.isArray(targetPhase.blockers) && targetPhase.blockers[0] ? targetPhase.blockers[0] : null;
    const shortLabel = ctx.labels.PHASE_SHORT_LABELS[targetPhase.id] || targetPhase.label || targetPhase.id;
    const stepTag = core.t("bước {index}. {label}", { index: order.indexOf(targetPhase.id) + 1, label: shortLabel });

    if (firstBlocker && firstBlocker.code === "dialogue_narrator_speaker" && firstBlocker.chapter_id) {
      return {
        kind: "repair",
        label: core.t("Sửa người nói"),
        desc: firstBlocker.message || core.t("Cần sửa người nói trước khi tiếp tục {step}.", { step: stepTag }),
        disabled: inert,
        pauseMode: false,
        targetPhase,
        advanceTabToPhaseId,
        blocker: firstBlocker,
        mode: "single",
      };
    }

    if (firstBlocker && firstBlocker.settings_tab) {
      return {
        kind: "settings",
        label: firstBlocker.label || core.t("Mở Cài đặt"),
        desc: firstBlocker.message || core.t("Thiếu cấu hình để chạy {step}.", { step: stepTag }),
        disabled: Boolean(state.busyUpload),
        pauseMode: false,
        targetPhase,
        advanceTabToPhaseId: null,
        blocker: firstBlocker,
        mode: autoOn ? "continue" : "single",
      };
    }

    if (targetPhase.state === "uncertain") {
      const uncertainBody = (firstBlocker && firstBlocker.message)
        || core.t("Có yêu cầu AI chưa rõ kết quả ở {step}.", { step: stepTag });
      const desc = selectedDoneIndex !== null
        ? core.t("Bước {index} đã xong · {detail}", { index: selectedDoneIndex, detail: uncertainBody })
        : uncertainBody;
      return {
        kind: "retry",
        label: core.t("Xác nhận gửi lại"),
        desc,
        disabled: inert,
        pauseMode: false,
        targetPhase,
        advanceTabToPhaseId,
        blocker: firstBlocker,
        mode: autoOn ? "continue" : "single",
      };
    }

    if (targetPhase.state === "running") {
      return {
        kind: "refreshing",
        label: defaultActionLabel,
        desc: "",
        disabled: true,
        pauseMode: false,
        targetPhase,
        advanceTabToPhaseId: null,
        blocker: null,
        mode: autoOn ? "continue" : "single",
      };
    }

    if (targetPhase.state === "blocked" || !targetPhase.can_run) {
      return {
        kind: "blocked",
        label: defaultActionLabel,
        desc: (firstBlocker && firstBlocker.message) || core.t("Chưa đủ điều kiện để chạy {step}.", { step: stepTag }),
        disabled: true,
        pauseMode: false,
        targetPhase,
        advanceTabToPhaseId: null,
        blocker: firstBlocker,
        mode: autoOn ? "continue" : "single",
      };
    }

    if (autoOn) {
      const remainingAi = phases.some((p) => p && p.state !== "done" && phaseMayIncurAiCost(p, voiceStrategy));
      const desc = hasProgress
        ? (remainingAi
          ? core.t("Đã bật chế độ tự động · Chạy tiếp từ {step} tới bước 5 (có thể dùng AI)", { step: stepTag })
          : core.t("Đã bật chế độ tự động · Chạy tiếp từ {step} tới bước 5 (cục bộ, 0 phí AI)", { step: stepTag }))
        : (remainingAi
          ? core.t("Tự động chạy từ {step} đến khi ghép MP3 (có thể dùng AI).", { step: stepTag })
          : core.t("Tự động chạy từ {step} đến khi ghép MP3 trên máy.", { step: stepTag }));
      return {
        kind: "run",
        label: defaultActionLabel,
        desc,
        disabled: inert,
        pauseMode: false,
        targetPhase,
        advanceTabToPhaseId: null,
        blocker: null,
        mode: "continue",
      };
    }

    const singleAi = phaseMayIncurAiCost(targetPhase, voiceStrategy);
    const singleDesc = singleAi
      ? core.t("Đã tắt chế độ tự động · Chạy riêng {step} (có thể dùng AI)", { step: stepTag })
      : core.t("Đã tắt chế độ tự động · Chạy riêng {step} (cục bộ, 0 phí AI)", { step: stepTag });
    const desc = selectedDoneIndex !== null
      ? core.t("Bước {index} đã xong · {detail}", { index: selectedDoneIndex, detail: singleDesc })
      : singleDesc;
    return {
      kind: "run",
      label: defaultActionLabel,
      desc,
      disabled: inert,
      pauseMode: false,
      targetPhase,
      advanceTabToPhaseId,
      blocker: null,
      mode: "single",
    };
  }

  function resolveMergedAudioDescriptor(detail) {
    const merged = detail && detail.merged_audio;
    if (!merged || typeof merged !== "object") return null;
    const ed = actions.getDetailEdition(detail);
    const edLang = ed ? actions.getEditionLanguage(detail) : "";
    const edLangLabel = edLang ? actions.getEditionLanguageLabel(edLang, ed.language_label || "") : "";
    const keyLangPart = edLang ? `:${edLang}` : "";

    if (merged.available && (merged.stream_url || merged.download_url)) {
      const scope = detail.selected_volume_id === null ? "all" : String(detail.selected_volume_id);
      const scopeLabel = detail.selected_volume_id === null
        ? core.t("Toàn bộ truyện")
        : (merged.scope_label || core.describeScope(detail, detail.selected_volume_id));
      return {
        isWholeBookFallback: false,
        scope,
        scopeLabel,
        editionLanguage: edLang,
        editionLanguageLabel: edLangLabel,
        filename: merged.filename || "",
        audioRevision: merged.audio_revision || "",
        streamUrl: merged.stream_url || null,
        downloadUrl: merged.download_url || null,
        timelineUrl: merged.timeline_url || null,
        key: `merged:${detail.id}${keyLangPart}:${scope}`,
      };
    }

    const wb = merged.whole_book;
    if (
      detail.selected_volume_id !== null &&
      merged.all_scope_available &&
      wb &&
      typeof wb === "object" &&
      wb.available !== false &&
      (wb.stream_url || wb.download_url)
    ) {
      const rawLabel = typeof wb.scope_label === "string" ? wb.scope_label.trim() : "";
      const scopeLabel = (!rawLabel || rawLabel === "Toàn bộ truyện" || rawLabel === "Entire book")
        ? core.t("Toàn bộ truyện")
        : rawLabel;
      return {
        isWholeBookFallback: true,
        scope: "all",
        scopeLabel,
        editionLanguage: edLang,
        editionLanguageLabel: edLangLabel,
        filename: wb.filename || "",
        audioRevision: wb.audio_revision || "",
        streamUrl: wb.stream_url || null,
        downloadUrl: wb.download_url || null,
        timelineUrl: wb.timeline_url || null,
        key: `merged:${detail.id}${keyLangPart}:all`,
      };
    }

    return null;
  }

  function renderPreviousExportBox(detail) {
    if (!workspacePresentation) return;
    const prevDesc = actions.resolvePreviousExportDescriptor(detail);
    const previousExport = derivePreviousExportViewModel(
      {
        detail,
        prevDesc,
        needsRebuild: detail ? actions.detailNeedsRebuild(detail) : false,
      },
      core,
    );
    workspacePresentation.setSlice("output", (prev) => ({
      ...prev,
      previousExport,
    }));
  }

  function renderAudioFolderButton(detail) {
    if (!workspacePresentation) return;
    const audioFolder = deriveAudioFolderViewModel(
      {
        detail,
        busyUpload: state.busyUpload,
        folderOpenBusy: state.folderOpenBusy,
      },
      core,
    );
    workspacePresentation.setSlice("output", (prev) => ({
      ...prev,
      audioFolder,
    }));
  }

  function renderSidebarEditionEngineControl(detail) {
    if (!workspacePresentation) return;
    const edition = actions.getDetailEdition(detail);
    const choices = detail && edition ? actions.resolveEditionEngineChoices(edition) : [];
    const vm = deriveSidebarEditionEngineViewModel(
      {
        detail,
        edition,
        editionBusy: state.editionBusy,
        choices,
        normalizeTtsEngine: actions.normalizeTtsEngine,
        getTtsEngineLabel: actions.getTtsEngineLabel,
      },
      core,
    );
    workspacePresentation.setSlice("sidebarVoices", (prev) => ({
      ...prev,
      ...vm,
    }));
  }

  function renderJobStatusBox(detail, nextBlockerInfo, primaryAction = null) {
    if (!workspacePresentation) return false;
    const action = primaryAction || (detail ? resolvePrimaryOutputAction(detail) : null);
    const { jobStatus, hasVisibleDescription } = deriveJobStatusViewModel(
      {
        detail,
        nextBlockerInfo,
        primaryAction: action,
        isJobPausing: actions.isJobPausing,
        formatPausingStatusMessage: actions.formatPausingStatusMessage,
        onRunSpeakerRepair: (projectId, chapterId) => actions.runSpeakerRepair(projectId, chapterId),
        onOpenSettingsPage: (tab, opts) => actions.openSettingsPage(tab, opts),
      },
      core,
    );
    workspacePresentation.batch(() => {
      workspacePresentation.setSlice("jobStatus", jobStatus);
      actions.syncPrimaryActionDescribedBy(hasVisibleDescription);
    });
    return !jobStatus.hidden;
  }

  function resolveRerunAllAction(detail) {
    const label = core.t("Chạy lại toàn bộ");
    if (!detail || !Array.isArray(detail.phases) || detail.phases.length === 0) {
      return Object.freeze({
        visible: false,
        disabled: true,
        label,
        ariaLabel: label,
        title: undefined,
      });
    }
    const hasStartedWork = Boolean(
      detail.pending_rerun ||
      detail.phases.some(
        (p) =>
          p &&
          (p.state === "done" ||
            (p.state === "partial" && Number(p.done_units || 0) > 0) ||
            p.state === "uncertain"),
      ),
    );
    if (!hasStartedWork) {
      return Object.freeze({
        visible: false,
        disabled: true,
        label,
        ariaLabel: label,
        title: undefined,
      });
    }

    const inert = Boolean(
      state.scopeTransitioning ||
      state.busyUpload ||
      state.deleteBusy ||
      state.primaryRequestBusy ||
      state.phaseRerunRequestBusy ||
      state.chapterInclusionBusy ||
      state.editionBusy,
    );
    const jobActive = Boolean(detail.job && detail.job.active);
    const supportsPipeline = Boolean(detail.supports_pipeline);
    const readOnly = isReadOnlyDetail(detail);
    const sourceUnconfirmed = isSourceUnconfirmedDetail(detail);
    const analyzePhase = detail.phases.find((p) => p && p.id === "analyze") || null;
    const hasIncludedChapters = detail.stats
      ? Number(detail.stats.included_chapters) > 0
      : (Number(analyzePhase && analyzePhase.total_units) || 0) > 0;
    const analyzeBlocked = Boolean(
      !analyzePhase ||
      analyzePhase.state === "running" ||
      analyzePhase.state === "uncertain" ||
      analyzePhase.state === "blocked" ||
      (Array.isArray(analyzePhase.blockers) && analyzePhase.blockers.length > 0),
    );
    const disabled = Boolean(
      inert ||
      !supportsPipeline ||
      readOnly ||
      sourceUnconfirmed ||
      jobActive ||
      !hasIncludedChapters ||
      analyzeBlocked,
    );

    const scopeText = core.describeScope(detail, detail.selected_volume_id);
    const ed = actions.getDetailEdition(detail);
    const edLang = ed ? actions.getEditionLanguage(detail) : "";
    const langLabel = edLang ? actions.getEditionLanguageLabel(edLang, ed.language_label || "") : "";
    const ariaLabel = langLabel
      ? core.t("Chạy lại toàn bộ · {language} ({scope})", { language: langLabel, scope: scopeText })
      : core.t("Chạy lại toàn bộ ({scope})", { scope: scopeText });
    const title = readOnly
      ? core.t("Chạy lại toàn bộ từ bước phân tích (chế độ chỉ đọc)")
      : (langLabel
        ? core.t("Chạy lại toàn bộ từ bước 1 (Phân tích) tới bước ghép cho {language} · {scope}.", {
            language: langLabel,
            scope: scopeText,
          })
        : core.t("Chạy lại toàn bộ từ bước 1 (Phân tích) tới bước ghép cho {scope}.", {
            scope: scopeText,
          }));

    return Object.freeze({
      visible: true,
      disabled,
      label,
      ariaLabel,
      title,
    });
  }

  function handleRerunAllClick(event) {
    const btn = event && event.currentTarget ? event.currentTarget : null;
    if ((btn && btn.disabled) || state.phaseRerunRequestBusy) return;
    if (
      state.scopeTransitioning ||
      state.busyUpload ||
      state.deleteBusy ||
      state.primaryRequestBusy ||
      state.chapterInclusionBusy ||
      state.editionBusy
    ) {
      return;
    }
    const live = state.projectDetail;
    if (!live) return;
    if (state.selectedProjectId && state.selectedProjectId !== live.id) return;
    if (state.selectedVolumeId !== undefined && state.selectedVolumeId !== live.selected_volume_id) return;
    const action = resolveRerunAllAction(live);
    if (!action.visible || action.disabled) return;
    actions.openRerunConfirmDialog({
      kind: "rerun_all",
      detail: live,
      phase: null,
      opener: btn,
    });
  }

  function renderOutputPane(detail) {
    const action = resolvePrimaryOutputAction(detail);
    const rerunAll = resolveRerunAllAction(detail);
    const desiredAuto = core.isPhaseAutoEnabled();

    const applyOutputSlices = () => {
      if (workspacePresentation) {
        workspacePresentation.setSlice("output", (prev) => ({
          ...prev,
          phaseAutoChecked: desiredAuto,
          primary: Object.freeze({
            ...prev.primary,
            label: action.label,
            title: action.desc || undefined,
            disabled: Boolean(action.disabled),
            pauseMode: Boolean(action.pauseMode),
          }),
          rerunAll,
        }));
      }
      renderAudioFolderButton(detail);

      if (!detail) {
        const merged = deriveMergedActionsViewModel({ detail: null }, core);
        if (workspacePresentation) {
          workspacePresentation.setSlice("output", (prev) => ({
            ...prev,
            merged,
          }));
        }
        renderPreviousExportBox(null);
        renderJobStatusBox(null, null, action);
        if (workspacePresentation) {
          workspacePresentation.setSlice("sidebarVoices", (prev) => ({
            ...prev,
            headingText: deriveVoicesHeading(null, core),
            omniAddWrapHidden: true,
            omniAddBtnDisabled: true,
            editionEngineRowHidden: true,
            editionEngineOptions: Object.freeze([]),
            editionEngineValue: "auto",
            editionEngineDisabled: false,
            rows: Object.freeze([]),
            onOpenVoiceDialog: null,
            voicesEmptyHidden: false,
            voicesEmptyText: core.t("Chọn hoặc tạo dự án để xem danh sách giọng đọc."),
          }));
        }
        return;
      }

      const nextBlockerInfo = inspectNextPhaseBlocker(detail);
      const mergedDesc = resolveMergedAudioDescriptor(detail);
      const merged = deriveMergedActionsViewModel(
        { detail, mergedDesc, m4bBusy: Boolean(state.m4bExportBusy || state.busyUpload) },
        core,
      );
      if (workspacePresentation) {
        workspacePresentation.setSlice("output", (prev) => ({
          ...prev,
          merged,
        }));
      }
      renderPreviousExportBox(detail);
      renderJobStatusBox(detail, nextBlockerInfo, action);
      if (workspacePresentation) {
        workspacePresentation.setSlice("sidebarVoices", (prev) => ({
          ...prev,
          headingText: deriveVoicesHeading(detail, core),
        }));
      }
      renderSidebarEditionEngineControl(detail);
    };

    if (workspacePresentation) {
      workspacePresentation.batch(applyOutputSlices);
    } else {
      applyOutputSlices();
    }
  }

  function describeSidebarRoleVoice(roleItem, voicesData) {
    if (!roleItem || !roleItem.assigned) {
      return {
        text: core.t("Chưa gán giọng"),
        tone: "unassigned",
        assignedValid: false,
      };
    }
    const label = roleItem.voice_label || roleItem.voice_id || core.t("Chưa rõ");
    if (!roleItem.model_matches) {
      return {
        text: core.t("Khác mô hình ({label})", { label }),
        tone: "warning",
        assignedValid: false,
      };
    }
    if (voicesData && String(voicesData.engine || "").trim().toLowerCase() === "omnivoice") {
      const targetLang = actions.getEditionLanguage(state.projectDetail)
        || (typeof voicesData.reading_language === "string" ? voicesData.reading_language.trim().toLowerCase() : "")
        || (typeof voicesData.language === "string" ? voicesData.language.trim().toLowerCase() : "");
      const matchedVoice = Array.isArray(voicesData.catalog_voices)
        ? voicesData.catalog_voices.find((v) => v && v.id === roleItem.voice_id)
        : null;
      if (
        roleItem.language_matches === false ||
        (matchedVoice && targetLang && !voiceSupportsLanguage(matchedVoice, targetLang, { engine: "omnivoice" }))
      ) {
        return {
          text: core.t("Chưa hỗ trợ ngôn ngữ này ({label})", { label }),
          tone: "warning",
          assignedValid: false,
        };
      }
    }
    if (voicesData && voicesData.catalog_loaded && !roleItem.valid_in_catalog) {
      return {
        text: core.t("Ngoài danh mục ({label})", { label }),
        tone: "warning",
        assignedValid: false,
      };
    }
    return {
      text: label,
      tone: "assigned",
      assignedValid: true,
    };
  }

  function voiceRoleLabel(item) {
    const voicesMod = core.voicesApi();
    return voicesMod?.resolveRoleLabel?.(item) || item.label || item.role;
  }

  function formatVoiceTraits(roleItem) {
    if (!roleItem) return "";
    const rawTraits = typeof roleItem.traits === "string" ? roleItem.traits.trim() : "";
    const gender = typeof roleItem.gender === "string" ? roleItem.gender.trim().toLowerCase() : "";
    let genderLabel = "";
    if (gender === "male") genderLabel = core.t("Nam");
    else if (gender === "female") genderLabel = core.t("Nữ");
    else if (gender && gender !== "unknown" && gender !== "narrator") genderLabel = roleItem.gender.trim();

    if (genderLabel && rawTraits) return `${genderLabel} · ${rawTraits}`;
    if (rawTraits) return rawTraits;
    if (genderLabel) return genderLabel;
    return "";
  }

  function renderVoicesList(voicesData) {
    actions.renderSidebarTtsInstall(voicesData);
    actions.renderSidebarOmniAddVoice(voicesData);
    if (!workspacePresentation) {
      actions.syncPhaseWorkspaces();
      return;
    }
    const doc = core.getDoc();
    const focusedRole = doc?.activeElement?.closest?.("#voice-list .voice-row")?.dataset?.role;
    const prevDialogOpener = els.voiceDialog ? dialogOpeners.get(els.voiceDialog) : null;
    const dialogOpenedFromSidebar = Boolean(
      prevDialogOpener && (
        (els.voiceList && typeof els.voiceList.contains === "function" && els.voiceList.contains(prevDialogOpener)) ||
        (prevDialogOpener.dataset && prevDialogOpener.dataset.voiceOpener === "sidebar")
      ),
    );
    const prevSlice = workspacePresentation.getSlice("sidebarVoices");
    const vm = deriveSidebarVoicesViewModel(
      {
        voicesData,
        hasProjectDetail: Boolean(state.projectDetail),
        prevEmptyText: prevSlice.voicesEmptyText,
        onOpenVoiceDialog: actions.openVoiceDialog,
        voiceRoleLabel,
        describeSidebarRoleVoice,
        formatVoiceTraits,
      },
      core,
    );

    workspacePresentation.setSlice("sidebarVoices", (prev) => ({
      ...prev,
      ...vm,
    }));

    if (vm.rows.length > 0) {
      if (dialogOpenedFromSidebar && els.voiceDialog?.open && state.pendingVoiceRole?.role) {
        const openerBtn = actions.findVoiceRowButton(state.pendingVoiceRole.role);
        if (openerBtn) dialogOpeners.set(els.voiceDialog, openerBtn);
      } else if (focusedRole) {
        const focusBtn = actions.findVoiceRowButton(focusedRole);
        if (focusBtn && doc && doc.activeElement !== focusBtn) {
          core.safeFocus(focusBtn);
        }
      }
    }
    actions.syncPhaseWorkspaces();
  }

  function renderRunsPicker(runsPayload) {
    if (!workspacePresentation) return;
    const vm = deriveRunsPickerViewModel(
      {
        detail: state.projectDetail,
        runsPayload,
        busyUpload: state.busyUpload,
      },
      core,
    );
    workspacePresentation.setSlice("chapterPane", (prev) => ({
      ...prev,
      ...vm,
    }));
  }

  function buildMergedPlayerTrack(detail, mergedDesc) {
    const langLabel = mergedDesc.editionLanguageLabel || "";
    return {
      kind: "merged",
      key: mergedDesc.key,
      projectId: detail.id,
      chapterId: null,
      scope: mergedDesc.scope,
      scopeLabel: mergedDesc.scopeLabel,
      isWholeBookFallback: mergedDesc.isWholeBookFallback,
      isPreviousExport: false,
      editionLanguage: mergedDesc.editionLanguage || "",
      editionLanguageLabel: langLabel,
      filename: mergedDesc.filename || "",
      title: langLabel
        ? core.t("MP3 gộp · {language} · {scope}", { language: langLabel, scope: mergedDesc.scopeLabel })
        : core.t("MP3 gộp · {scope}", { scope: mergedDesc.scopeLabel }),
      audioUrl: mergedDesc.streamUrl,
      downloadUrl: mergedDesc.downloadUrl,
      timelineUrl: mergedDesc.timelineUrl,
      audioRevision: mergedDesc.audioRevision || "",
    };
  }

  function buildPreviousExportPlayerTrack(detail, prevDesc) {
    const langLabel = prevDesc.languageLabel || "";
    return {
      kind: "merged",
      key: prevDesc.key,
      projectId: detail.id,
      chapterId: null,
      scope: prevDesc.scope,
      scopeLabel: prevDesc.scopeLabel,
      isWholeBookFallback: prevDesc.scope === "all",
      isPreviousExport: true,
      editionLanguage: prevDesc.language || "",
      editionLanguageLabel: langLabel,
      filename: prevDesc.filename || "",
      title: langLabel
        ? core.t("Bản xuất trước · {language}", { language: langLabel })
        : core.t("Bản xuất trước"),
      audioUrl: prevDesc.streamUrl,
      downloadUrl: prevDesc.downloadUrl,
      timelineUrl: null,
      audioRevision: prevDesc.audioRevision || "",
    };
  }

  function playPreviousExportAudio(detail) {
    const prevDesc = actions.resolvePreviousExportDescriptor(detail);
    const player = core.playerApi();
    if (!player || !prevDesc || !prevDesc.streamUrl) {
      core.showToast(core.t("Chưa có bản xuất trước khả dụng cho phạm vi này."), "error");
      return;
    }
    player.loadTrack(buildPreviousExportPlayerTrack(detail, prevDesc), { autoplay: true });
  }

  function syncPlayerForChapter(detail, chapter, { autoplay = false, preferChapter = false } = {}) {
    const player = core.playerApi();
    if (!player) return;
    if (!detail || !chapter) {
      player.clearTrack();
      return;
    }
    const ed = actions.getDetailEdition(detail);
    const edLang = ed ? actions.getEditionLanguage(detail) : "";
    const edLangLabel = edLang ? actions.getEditionLanguageLabel(edLang, ed.language_label || "") : "";
    const mergedDesc = resolveMergedAudioDescriptor(detail);
    const prevDesc = actions.resolvePreviousExportDescriptor(detail);
    const curTrack = player.getState().track;
    const keepingActivePrevious = Boolean(
      !preferChapter &&
      prevDesc &&
      prevDesc.streamUrl &&
      curTrack &&
      curTrack.isPreviousExport &&
      curTrack.projectId === detail.id &&
      curTrack.key === prevDesc.key,
    );
    if (keepingActivePrevious) {
      player.loadTrack(buildPreviousExportPlayerTrack(detail, prevDesc), { autoplay });
      return;
    }
    const keepingActiveMerged = Boolean(
      !preferChapter &&
      mergedDesc &&
      mergedDesc.streamUrl &&
      curTrack &&
      curTrack.kind === "merged" &&
      !curTrack.isPreviousExport &&
      curTrack.projectId === detail.id &&
      curTrack.key === mergedDesc.key,
    );
    if (keepingActiveMerged) {
      player.loadTrack(buildMergedPlayerTrack(detail, mergedDesc), { autoplay });
      return;
    }
    if (chapter.audio_ready && chapter.audio_url && !chapter.audio_stale) {
      const key = edLang ? `${detail.id}:${edLang}:${chapter.id}` : `${detail.id}:${chapter.id}`;
      player.loadTrack(
        {
          kind: "chapter",
          key,
          projectId: detail.id,
          chapterId: chapter.id,
          title: chapter.title,
          editionLanguage: edLang,
          editionLanguageLabel: edLangLabel,
          isPreviousExport: false,
          filename: chapter.filename || "",
          audioUrl: chapter.audio_url,
          downloadUrl: chapter.download_url,
          timelineUrl: chapter.timeline_url,
          audioRevision: chapter.audio_revision || "",
        },
        { autoplay },
      );
      return;
    }
    if (mergedDesc && mergedDesc.streamUrl && chapter.audio_merged_only) {
      player.loadTrack(buildMergedPlayerTrack(detail, mergedDesc), { autoplay });
      return;
    }
    player.clearTrack();
  }

  async function selectChapter(chapterId, { forceReaderReload = false } = {}) {
    const detail = state.projectDetail;
    if (!detail) return;
    const ch = (detail.chapters || []).find((c) => c.id === chapterId) || (detail.chapters || [])[0] || null;
    const prevChapterId = state.selectedChapterId;
    state.selectedChapterId = ch ? ch.id : null;
    notify();

    actions.renderReaderHeader(detail, ch);
    actions.syncChapterInclusionBars(detail, ch);
    syncPlayerForChapter(detail, ch, { autoplay: false, preferChapter: true });

    const reader = core.readerApi();
    if (reader && (forceReaderReload || prevChapterId !== state.selectedChapterId || reader.getState().chapterId !== state.selectedChapterId)) {
      await reader.loadChapter({
        projectId: detail.id,
        chapter: ch,
        detail,
        audioAvailable: Boolean(ch && ch.audio_ready && !ch.audio_stale),
      });
    }
  }

  function playMergedAudio(detail) {
    const mergedDesc = resolveMergedAudioDescriptor(detail);
    const player = core.playerApi();
    if (!player || !mergedDesc || !mergedDesc.streamUrl) {
      core.showToast(core.t("Chưa có tệp MP3 gộp hiện hành cho phạm vi này."), "error");
      return;
    }
    player.loadTrack(buildMergedPlayerTrack(detail, mergedDesc), { autoplay: true });
  }

  async function handleGuardedAudioDownloadClick(anchorEl, event) {
    if (!anchorEl || !event) return;
    if (
      event.metaKey ||
      event.ctrlKey ||
      event.shiftKey ||
      event.altKey ||
      (typeof event.button === "number" && event.button !== 0)
    ) {
      return;
    }
    if (anchorEl.dataset && anchorEl.dataset.bypassDownloadGuard === "1") {
      return;
    }
    const href = typeof anchorEl.getAttribute === "function" ? anchorEl.getAttribute("href") : anchorEl.href;
    if (
      !href ||
      anchorEl.hidden ||
      (typeof anchorEl.getAttribute === "function" && anchorEl.getAttribute("aria-disabled") === "true")
    ) {
      if (typeof event.preventDefault === "function") event.preventDefault();
      return;
    }
    const fetchFn = getHeadFetchImpl();
    if (!fetchFn) {
      return;
    }
    if (typeof event.preventDefault === "function") event.preventDefault();
    const projectId = state.selectedProjectId;
    const volumeId = state.selectedVolumeId;
    const isCurrentLink = () => !state.disposed && anchorEl.isConnected !== false &&
      state.selectedProjectId === projectId && state.selectedVolumeId === volumeId &&
      anchorEl.getAttribute("href") === href;
    try {
      const resp = await fetchFn(href, {
        method: "HEAD",
        credentials: "same-origin",
        headers: { "X-Studio-Locale": core.uiLocale() },
      });
      if (!isCurrentLink()) return;
      if (resp.ok || resp.status === 405) {
        const contentType = String(resp.headers && resp.headers.get ? (resp.headers.get("content-type") || "") : "").toLowerCase();
        if (resp.status !== 405 && contentType.includes("application/json")) {
          throw Object.assign(new Error("stale"), { status: 409 });
        }
        if (anchorEl.dataset) anchorEl.dataset.bypassDownloadGuard = "1";
        try {
          anchorEl.click();
        } finally {
          if (anchorEl.dataset) delete anchorEl.dataset.bypassDownloadGuard;
        }
        return;
      }
      if (resp.status !== 409 && resp.status !== 404) {
        core.showToast(core.t("Không thể tải tệp MP3 lúc này."), "error");
        return;
      }
    } catch (_err) {
      if (!isCurrentLink()) return;
    }
    // Withdraw the rejected export URL until the server supplies the current revision.
    const exportKind = anchorEl === els.downloadMergedLink ? "merged" :
      anchorEl === els.downloadPreviousExportLink ? "previousExport" : null;
    if (exportKind && workspacePresentation) {
      workspacePresentation.setSlice("output", (output) => ({
        ...output,
        [exportKind]: { ...output[exportKind], downloadHref: undefined },
      }));
    }
    core.showToast(core.t("Liên kết MP3 đã cũ hoặc không còn hiệu lực. Đang tải lại trạng thái mới nhất…"), "error");
    if (projectId) {
      actions.loadProject(projectId, volumeId, { silent: true, preserveView: true }).catch(() => {});
    }
  }

  async function handleStaleOrBrokenAudioTrack(track, { isAudioError = false } = {}) {
    const key = track ? `${track.projectId || ""}:${track.key || ""}:${track.audioRevision || ""}:${track.audioUrl || ""}` : "";
    let isStale = !isAudioError;
    const fetchFn = getHeadFetchImpl();
    if (isAudioError && track && track.audioUrl && fetchFn) {
      try {
        const resp = await fetchFn(track.audioUrl, {
          method: "HEAD",
          credentials: "same-origin",
          headers: { "X-Studio-Locale": core.uiLocale() },
        });
        if (state.disposed) return;
        if (resp.status === 409 || resp.status === 404) {
          isStale = true;
        }
      } catch (_err) {
        // Network error — keep default playback error message.
      }
    }
    if (state.disposed) return;
    if (isStale) {
      core.showToast(core.t("Liên kết MP3 đã cũ hoặc không còn hiệu lực. Đang tải lại trạng thái mới nhất…"), "error");
      if (key && state.lastStaleAudioRefreshKey !== key && state.selectedProjectId) {
        state.lastStaleAudioRefreshKey = key;
        actions.loadProject(state.selectedProjectId, state.selectedVolumeId, { silent: true, preserveView: true }).catch(() => {});
      }
      return;
    }
    core.showToast(core.t("Không phát được tệp MP3 này."), "error");
  }

  return {
    inspectNextPhaseBlocker,
    getEffectiveVoiceStrategy,
    phaseMayIncurAiCost,
    findNextIncompletePhase,
    resolvePrimaryOutputAction,
    resolveRerunAllAction,
    handleRerunAllClick,
    resolveMergedAudioDescriptor,
    renderPreviousExportBox,
    renderAudioFolderButton,
    renderOutputPane,
    renderSidebarEditionEngineControl,
    renderJobStatusBox,
    describeSidebarRoleVoice,
    voiceRoleLabel,
    formatVoiceTraits,
    renderVoicesList,
    renderRunsPicker,
    buildMergedPlayerTrack,
    buildPreviousExportPlayerTrack,
    playPreviousExportAudio,
    syncPlayerForChapter,
    selectChapter,
    playMergedAudio,
    handleGuardedAudioDownloadClick,
    handleStaleOrBrokenAudioTrack,
  };
}
