import {
  visiblePhaseOrder,
  SOURCE_BCP47_RE,
  SOURCE_PRESET_CODES,
} from "./constants.js";
import { configuredAudioLanguages } from "./audioVersions.js";
import {
  CANONICAL_EDITION_SET,
  defaultTtsEnginesForLanguage,
  formatEditionLanguageLabel,
  formatSourceLanguageLabel,
} from "../../i18n/languages.js";
import {
  deriveEditionBarViewModel,
  deriveEditionSourceControlsViewModel,
  deriveReaderSubtitleViewModel,
  deriveReaderTitle,
} from "./presentation/index.js";

export function createEditionsModule(ctx) {
  const { state, els, actions, core, notify, workspacePresentation } = ctx;
  let forceResetSourceDraft = false;
  let editionAddScopeKey = "";
  let editionAddOpen = false;
  let editionAddLanguage = "";

  function parsePositiveVolumeId(raw) {
    if (typeof raw === "number") {
      return Number.isSafeInteger(raw) && raw > 0 ? raw : null;
    }
    if (typeof raw === "string" && /^[1-9]\d*$/.test(raw)) {
      const parsed = Number(raw);
      if (Number.isSafeInteger(parsed) && parsed > 0) return parsed;
    }
    return null;
  }

  function buildVolumeQuery(volumeId, language = "") {
    const parts = [];
    const validId = parsePositiveVolumeId(volumeId);
    if (validId !== null) {
      parts.push(`volume_id=${encodeURIComponent(String(validId))}`);
    }
    const cleanLang = typeof language === "string" ? language.trim().toLowerCase() : "";
    if (cleanLang) {
      parts.push(`language=${encodeURIComponent(cleanLang)}`);
    }
    return parts.length > 0 ? `?${parts.join("&")}` : "";
  }

  function getDetailEdition(detail = state.projectDetail) {
    return detail && detail.edition && typeof detail.edition === "object" ? detail.edition : null;
  }

  function getEditionLanguage(detail = state.projectDetail) {
    const ed = getDetailEdition(detail);
    if (!ed || typeof ed.language !== "string") return "";
    return ed.language.trim().toLowerCase();
  }

  function getEditionLanguageLabel(code, fallback = "") {
    return formatEditionLanguageLabel(code, {
      fallback,
      t: core.t,
      locale: core.uiLocale(),
    });
  }

  function getSourceLanguageLabel(code, fallback = "") {
    return formatSourceLanguageLabel(code, {
      fallback,
      t: core.t,
      locale: core.uiLocale(),
    });
  }

  function isValidSourceBcp47(raw) {
    const cleaned = String(raw || "").trim();
    if (!cleaned) return false;
    const lower = cleaned.toLowerCase();
    if (lower === "other" || lower === "unknown" || lower === "und") return false;
    return SOURCE_BCP47_RE.test(cleaned);
  }

  function resolveSelectedSourceLanguageCode() {
    const selVal = String((els.editionSourceSelect && els.editionSourceSelect.value) || "").trim();
    if (!selVal) return "";
    if (selVal === "other") {
      const customVal = String((els.editionSourceCustomInput && els.editionSourceCustomInput.value) || "").trim();
      return isValidSourceBcp47(customVal) ? customVal : "";
    }
    return isValidSourceBcp47(selVal) ? selVal : "";
  }

  function syncEditionSourceControlsState(detail = state.projectDetail) {
    const edition = getDetailEdition(detail);
    if (!detail || !edition || !workspacePresentation) return;
    const prevEdition = workspacePresentation.getSlice("edition");
    const draftSelectValue =
      els.editionSourceSelect && els.editionSourceSelect.value !== undefined
        ? String(els.editionSourceSelect.value)
        : prevEdition.sourceBar.selectValue;
    const draftCustomValue =
      els.editionSourceCustomInput && els.editionSourceCustomInput.value !== undefined
        ? String(els.editionSourceCustomInput.value)
        : prevEdition.sourceBar.customInputValue;
    const sourceBar = deriveEditionSourceControlsViewModel(
      {
        detail,
        edition,
        editionBusy: state.editionBusy,
        busyUpload: state.busyUpload,
        prevSourceBar: prevEdition.sourceBar,
        draftSelectValue,
        draftCustomValue,
        isValidSourceBcp47,
      },
      core,
    );
    workspacePresentation.setSlice("edition", (prev) => ({
      ...prev,
      sourceBar,
    }));
  }

  function isOriginalReadingEdition(edition) {
    if (!edition || typeof edition !== "object") return false;
    const mode = typeof edition.mode === "string" ? edition.mode.trim().toLowerCase() : "";
    if (mode === "original" || mode === "read_original" || mode === "source") return true;
    const src = typeof edition.source_language === "string" ? edition.source_language.trim().toLowerCase().split("-")[0] : "";
    const tgt = typeof edition.language === "string" ? edition.language.trim().toLowerCase().split("-")[0] : "";
    return Boolean(!mode && edition.source_confirmed && src && tgt && src === tgt);
  }

  function resolveEditionEngineChoices(edition) {
    if (!edition || typeof edition !== "object") return [];
    const seen = new Set();
    const out = [];
    const pushEngine = (rawId, meta = null) => {
      const id = actions.normalizeTtsEngine(rawId);
      if (!id || seen.has(id)) return;
      seen.add(id);
      out.push({
        id,
        label: actions.getTtsEngineLabel(id) || id,
        configured: meta && typeof meta.configured === "boolean" ? meta.configured : undefined,
      });
    };
    if (Array.isArray(edition.tts_engine_choices) && edition.tts_engine_choices.length > 0) {
      for (const item of edition.tts_engine_choices) {
        if (!item || typeof item !== "object" || item.compatible === false) continue;
        pushEngine(item.id || item.engine, item);
      }
    } else {
      const defaults = defaultTtsEnginesForLanguage(edition.language);
      for (const engId of defaults) {
        pushEngine(engId);
      }
      if (edition.tts_engine) pushEngine(edition.tts_engine);
    }
    if (edition.tts_engine_override) {
      pushEngine(edition.tts_engine_override);
    }
    return out;
  }

  function detailNeedsRebuild(detail) {
    if (!detail || typeof detail !== "object") return false;
    const ed = getDetailEdition(detail);
    if (ed && (ed.must_rebuild || ed.needs_rebuild || ed.export_stale || ed.audio_stale)) return true;
    if (detail.must_rebuild || detail.needs_rebuild || detail.export_stale) return true;
    if (detail.merged_audio && (detail.merged_audio.stale || detail.merged_audio.must_rebuild || detail.merged_audio.needs_rebuild)) {
      return true;
    }
    if (Array.isArray(detail.chapters)) {
      return detail.chapters.some((ch) => ch && ch.included !== false && (ch.audio_stale || ch.must_rebuild || ch.needs_rebuild));
    }
    return false;
  }

  function resolvePreviousExportDescriptor(detail) {
    if (!detail || typeof detail !== "object") return null;
    const ed = getDetailEdition(detail);
    const raw = (ed && ed.previous_export && typeof ed.previous_export === "object")
      ? ed.previous_export
      : (detail.previous_export && typeof detail.previous_export === "object" ? detail.previous_export : null);
    if (!raw) return null;
    const streamUrl = raw.stream_url || raw.url || null;
    const downloadUrl = raw.download_url || raw.url || null;
    if (!streamUrl && !downloadUrl) return null;
    const langCode = String(raw.language || (ed && ed.language) || "").trim().toLowerCase();
    const langLabel = langCode ? getEditionLanguageLabel(langCode, raw.language_label || "") : "";
    const scope = raw.scope || (detail.selected_volume_id === null ? "all" : String(detail.selected_volume_id));
    const scopeLabel = raw.scope_label || (scope === "all" ? core.t("Toàn bộ truyện") : core.describeScope(detail, detail.selected_volume_id));
    return {
      streamUrl,
      downloadUrl,
      filename: raw.filename || "",
      scope,
      scopeLabel,
      language: langCode,
      languageLabel: langLabel,
      label: raw.label || "",
      audioRevision: raw.audio_revision || "",
      key: `prev-export:${detail.id}:${langCode || "default"}:${scope}:${raw.audio_revision || streamUrl || downloadUrl}`,
    };
  }

  function handleReaderChapterTitleToggle() {
    const curDetail = state.projectDetail;
    const curChapter = actions.getSelectedChapter(curDetail);
    if (!curDetail || !curChapter) return;
    const key = actions.buildChapterScopeKey(curDetail, curChapter.id);
    if (curChapter.included !== false && state.revealedChapterActionKey === key) {
      state.revealedChapterActionKey = "";
    } else {
      state.revealedChapterActionKey = key;
    }
    actions.syncChapterInclusionBars(curDetail, curChapter);
  }

  function renderReaderSubtitle(detail, chapter) {
    if (!workspacePresentation) return;
    const vm = deriveReaderSubtitleViewModel(
      {
        detail,
        chapter,
        revealedChapterActionKey: state.revealedChapterActionKey,
        buildChapterScopeKey: actions.buildChapterScopeKey,
        onToggleChapterInclusionBar: handleReaderChapterTitleToggle,
      },
      core,
    );
    workspacePresentation.setSlice("readerHeader", (prev) => ({
      ...prev,
      ...vm,
    }));
  }

  function renderEditionBar(detail) {
    if (!workspacePresentation) return;
    const edition = getDetailEdition(detail);
    const prevEdition = workspacePresentation.getSlice("edition");
    const addScopeKey = detail ? `${detail.id}:${detail.selected_volume_id ?? "all"}:${detail.active_run_number || 1}` : "";
    if (editionAddScopeKey !== addScopeKey) {
      editionAddScopeKey = addScopeKey;
      editionAddOpen = false;
      editionAddLanguage = "";
    }
    if (detail && edition) {
      const rawSrc = typeof edition.source_language === "string" ? edition.source_language.trim() : "";
      const sourceScopeKey = `${detail.id || ""}:${detail.selected_volume_id ?? "all"}:${rawSrc}:${edition.mixed_source_languages ? "m" : "s"}:${edition.source_confirmed === false ? "0" : "1"}`;
      if (state.editionSourceScopeKey !== sourceScopeKey) {
        state.editionSourceScopeKey = sourceScopeKey;
        state.editionSourceEditorOpen = false;
      }
    }
    const shouldResetDraft = forceResetSourceDraft;
    forceResetSourceDraft = false;

    const draftSelectValue =
      els.editionSourceSelect && els.editionSourceSelect.value !== undefined
        ? String(els.editionSourceSelect.value)
        : undefined;
    const draftCustomValue =
      els.editionSourceCustomInput && els.editionSourceCustomInput.value !== undefined
        ? String(els.editionSourceCustomInput.value)
        : undefined;

    const vm = deriveEditionBarViewModel(
      {
        detail,
        edition,
        editionBusy: state.editionBusy,
        busyUpload: state.busyUpload,
        editionSourceEditorOpen: state.editionSourceEditorOpen,
        editionAddOpen,
        editionAddLanguage,
        prevSourceBar: prevEdition.sourceBar,
        draftSelectValue,
        draftCustomValue,
        forceResetSourceDraft: shouldResetDraft,
        getEditionLanguage,
        getEditionLanguageLabel,
        getSourceLanguageLabel,
        isOriginalReadingEdition,
        detailNeedsRebuild,
        isValidSourceBcp47,
        sourcePresetCodes: SOURCE_PRESET_CODES,
      },
      core,
    );
    workspacePresentation.setSlice("edition", vm);
    if (typeof ctx.notifyIfChanged === "function") ctx.notifyIfChanged();
  }

  async function patchProjectEdition(patchFields, { toastSuccess = "" } = {}) {
    const detail = state.projectDetail;
    const edition = getDetailEdition(detail);
    if (!detail || !detail.id || !edition || state.editionBusy || state.busyUpload) return null;
    if (detail.job && detail.job.active) {
      core.showToast(core.t("Dự án đang chạy tác vụ nền. Hãy tạm dừng hoặc đợi hoàn tất trước khi đổi bản ngôn ngữ."), "error");
      renderEditionBar(detail);
      return null;
    }

    const targetProjectId = detail.id;
    const targetVolumeId = detail.selected_volume_id === undefined ? null : detail.selected_volume_id;
    const expectedRunNumber = Number.isInteger(detail.active_run_number) && detail.active_run_number > 0
      ? detail.active_run_number
      : 1;
    const expectedLanguage = getEditionLanguage(detail) || "vi";
    const nextLanguage = patchFields && typeof patchFields.language === "string" && patchFields.language.trim()
      ? patchFields.language.trim().toLowerCase()
      : expectedLanguage;
    const reqSeq = ++state.editionReqSeq;

    const body = {
      language: nextLanguage,
      expected_run_number: expectedRunNumber,
      expected_language: expectedLanguage,
    };
    if (targetVolumeId !== null && targetVolumeId !== undefined) {
      body.volume_id = targetVolumeId;
    }
    if (patchFields && patchFields.source_language !== undefined) {
      body.source_language = patchFields.source_language;
    }
    if (patchFields && patchFields.source_confirmed !== undefined) {
      body.source_confirmed = Boolean(patchFields.source_confirmed);
    }
    if (patchFields && patchFields.tts_engine !== undefined) {
      body.tts_engine = patchFields.tts_engine;
      const curOverride = typeof edition.tts_engine_override === "string"
        ? edition.tts_engine_override.trim().toLowerCase()
        : "";
      body.expected_tts_engine = curOverride || "auto";
    }

    state.editionBusy = true;
    notify();
    renderEditionBar(detail);
    actions.renderSidebarEditionEngineControl(detail);
    try {
      const updated = await actions.apiRequest(`/api/projects/${encodeURIComponent(targetProjectId)}/edition`, {
        method: "PATCH",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(body),
      });
      if (state.disposed || reqSeq !== state.editionReqSeq || state.selectedProjectId !== targetProjectId) {
        return null;
      }
      state.editionBusy = false;
      state.editionSourceEditorOpen = false;
      editionAddOpen = false;
      editionAddLanguage = "";
      state.projectDetail = updated;
      state.selectedVolumeId = updated.selected_volume_id === undefined ? null : updated.selected_volume_id;
      state.revealedChapterActionKey = "";
      forceResetSourceDraft = true;
      notify();
      const activeChapter = actions.getSelectedChapter(updated);
      const renderUpdated = () => {
        actions.renderProjectList();
        actions.renderVolumeAndChapters(updated);
        renderReaderHeader(updated, activeChapter);
        actions.renderOutputPane(updated);
      };
      if (workspacePresentation) {
        workspacePresentation.batch(renderUpdated);
      } else {
        renderUpdated();
      }

      const reader = core.readerApi();
      if (reader) {
        await reader.loadChapter({
          projectId: updated.id,
          chapter: activeChapter,
          detail: updated,
          audioAvailable: Boolean(activeChapter && activeChapter.audio_ready && !activeChapter.audio_stale),
          preserveScroll: false,
        });
      }
      if (state.disposed) return null;
      actions.syncPlayerForChapter(updated, activeChapter, { autoplay: false, preferChapter: true });
      actions.loadVoices(updated.id, updated.selected_volume_id, { language: getEditionLanguage(updated) });

      if (toastSuccess) {
        core.showToast(toastSuccess, "success");
      }
      return updated;
    } catch (err) {
      if (state.disposed) return null;
      if (reqSeq === state.editionReqSeq) {
        state.editionBusy = false;
        notify();
        if (state.projectDetail) {
          renderEditionBar(state.projectDetail);
          actions.renderSidebarEditionEngineControl(state.projectDetail);
        }
      }
      if (err && (err.code === "stale_run" || err.code === "stale_language" || err.code === "stale_edition" || err.code === "stale_revision")) {
        core.showToast(err.message || core.t("Bản ngôn ngữ hoặc phiên bản đã thay đổi. Đang đồng bộ lại…"), "error");
        if (state.selectedProjectId === targetProjectId) {
          await actions.loadProject(targetProjectId, state.selectedVolumeId, { silent: true, background: true }).catch(() => {});
        }
        return null;
      }
      core.showToast((err && err.message) || core.t("Không thể cập nhật thiết lập bản ngôn ngữ."), "error");
      return null;
    }
  }

  function closeEditionAddLanguage() {
    editionAddOpen = false;
    renderEditionBar(state.projectDetail);
    actions.safeFocus(els.editionAddToggle);
  }

  function toggleEditionAddLanguage() {
    const detail = state.projectDetail;
    if (!detail || state.editionBusy || state.busyUpload || detail.job?.active) return;
    if (editionAddOpen) {
      closeEditionAddLanguage();
      return;
    }
    // Render first so a project/run change resets its draft before opening.
    renderEditionBar(detail);
    editionAddOpen = true;
    renderEditionBar(detail);
    actions.safeFocus(els.editionAddLanguageSelect);
  }

  function handleEditionAddLanguageChange(nextValue) {
    editionAddLanguage = String(nextValue || "").trim().toLowerCase();
    renderEditionBar(state.projectDetail);
  }

  async function selectAudioVersion(nextValue, { allowCreate = false } = {}) {
    const detail = state.projectDetail;
    const edition = getDetailEdition(detail);
    const language = String(nextValue || "").trim().toLowerCase();
    if (!detail || !edition || !language || state.editionBusy || state.busyUpload) return null;
    const exists = configuredAudioLanguages(edition).includes(language);
    if (!exists && (!allowCreate || !CANONICAL_EDITION_SET.has(language))) return null;
    if (language === getEditionLanguage(detail)) {
      if (editionAddOpen) closeEditionAddLanguage();
      return null;
    }
    const updated = await patchProjectEdition({ language }, {
      toastSuccess: exists
        ? core.t("Đã chuyển sang bản {language}.", { language: getEditionLanguageLabel(language) })
        : core.t("Đã thêm bản âm thanh {language} từ nội dung gốc.", { language: getEditionLanguageLabel(language) }),
    });
    if (updated && !state.disposed && state.projectDetail === updated) {
      actions.safeFocus(els.editionLanguageSelect);
    }
    return updated;
  }

  function handleEditionAddLanguageSubmit() {
    const selected = String(els.editionAddLanguageSelect?.value || editionAddLanguage || "").trim();
    const fallback = workspacePresentation?.getSlice("edition").addLanguage.value || "";
    return selectAudioVersion(selected || fallback, { allowCreate: true });
  }

  async function handleEditionEngineChange(nextValue) {
    const detail = state.projectDetail;
    const edition = getDetailEdition(detail);
    if (!detail || !edition || state.editionBusy) return null;
    const cleaned = String(nextValue || "").trim().toLowerCase();
    const desired = !cleaned || cleaned === "auto" ? "auto" : actions.normalizeTtsEngine(cleaned);
    if (!desired) return null;
    const curOverride = typeof edition.tts_engine_override === "string"
      ? edition.tts_engine_override.trim().toLowerCase()
      : "";
    const curValue = curOverride || "auto";
    if (desired === curValue) return null;
    const toastSuccess = desired === "auto"
      ? core.t("Đã đặt bộ đọc bản này theo Tự động (cài đặt ứng dụng).")
      : core.t("Đã chọn bộ đọc {engine} cho bản ngôn ngữ này.", { engine: actions.getTtsEngineLabel(desired) || desired });
    return patchProjectEdition({ tts_engine: desired }, { toastSuccess });
  }

  async function handleSentenceMutated(result) {
    const detail = state.projectDetail;
    if (!detail || !detail.id) return;
    if (result && result.detail && result.detail.id === detail.id) {
      state.projectDetail = result.detail;
      notify();
      actions.renderVolumeAndChapters(result.detail);
      const activeChapter = actions.getSelectedChapter(result.detail);
      renderReaderHeader(result.detail, activeChapter);
      actions.renderOutputPane(result.detail);
      actions.syncPlayerForChapter(result.detail, activeChapter, { autoplay: false });
      return;
    }
    await actions.loadProject(detail.id, state.selectedVolumeId, {
      silent: true,
      background: true,
      preserveView: true,
      skipAuxFetches: true,
      language: getEditionLanguage(detail),
    }).catch(() => {});
  }

  function renderReaderHeader(detail, chapter, opts = {}) {
    if (!detail) {
      const clearHeader = () => {
        if (workspacePresentation) {
          workspacePresentation.setSlice("readerHeader", (prev) => ({
            ...prev,
            projectTitle: "Story Audiobook",
          }));
        }
        renderReaderSubtitle(null, null);
        actions.renderReaderChapterInclusion(null, null);
        renderEditionBar(null);
      };
      if (workspacePresentation) {
        workspacePresentation.batch(clearHeader);
      } else {
        clearHeader();
      }
      actions.clearPhaseStripAndPanels();
      return;
    }

    const hasPhases = Boolean(Array.isArray(detail.phases) && detail.phases.length > 0);
    const updateHeaderSlices = () => {
      if (workspacePresentation) {
        workspacePresentation.setSlice("readerHeader", (prev) => ({
          ...prev,
          projectTitle: deriveReaderTitle(detail, chapter, core),
        }));
      }
      renderReaderSubtitle(detail, chapter || null);
      actions.renderReaderChapterInclusion(detail, chapter);
      renderEditionBar(detail);

      if (hasPhases) {
        const prevPhases = workspacePresentation ? workspacePresentation.getSlice("phases") : null;
        const wasHidden = prevPhases ? Boolean(prevPhases.stripRowHidden) : true;

        const scopeKey = actions.buildPhaseScopeKey(detail);
        const scopeChanged = scopeKey !== state.phaseScopeKey;
        if (scopeChanged) {
          state.phaseScopeKey = scopeKey;
          state.selectedPhaseId = actions.pickInitialPhaseId(detail);
          state.phaseManualTabSelection = false;
        } else if (!visiblePhaseOrder(detail).includes(state.selectedPhaseId)) {
          state.selectedPhaseId = actions.pickInitialPhaseId(detail);
        }

        actions.syncPhaseTabButtons(detail);

        const targetIndex = Math.max(0, visiblePhaseOrder(detail).indexOf(state.selectedPhaseId));
        if (workspacePresentation) {
          workspacePresentation.setSlice("phases", (prev) => ({
            ...prev,
            stripRowHidden: false,
            selectedPhaseId: state.selectedPhaseId,
            selectedIndex: targetIndex,
            selectionSyncToken:
              scopeChanged || wasHidden || prev.selectedIndex !== targetIndex
                ? (prev.selectionSyncToken || 0) + 1
                : prev.selectionSyncToken || 0,
          }));
        }
      }
    };

    if (workspacePresentation) {
      workspacePresentation.batch(updateHeaderSlices);
    } else {
      updateHeaderSlices();
    }

    if (hasPhases) {
      actions.renderSelectedPhasePanel(detail, Object.assign({}, opts, { chapter }));
    } else {
      actions.clearPhaseStripAndPanels();
    }
  }

  return {
    parsePositiveVolumeId,
    buildVolumeQuery,
    getDetailEdition,
    getEditionLanguage,
    getEditionLanguageLabel,
    getSourceLanguageLabel,
    isValidSourceBcp47,
    resolveSelectedSourceLanguageCode,
    syncEditionSourceControlsState,
    isOriginalReadingEdition,
    resolveEditionEngineChoices,
    detailNeedsRebuild,
    resolvePreviousExportDescriptor,
    handleReaderChapterTitleToggle,
    renderReaderSubtitle,
    renderEditionBar,
    patchProjectEdition,
    selectAudioVersion,
    toggleEditionAddLanguage,
    closeEditionAddLanguage,
    handleEditionAddLanguageChange,
    handleEditionAddLanguageSubmit,
    handleEditionEngineChange,
    handleSentenceMutated,
    renderReaderHeader,
  };
}
