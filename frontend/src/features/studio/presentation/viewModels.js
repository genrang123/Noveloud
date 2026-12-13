import { visiblePhaseOrder } from "../constants.js";
import {
  DEFAULT_PHASE_PANELS,
  DEFAULT_PHASE_TABS,
  DEFAULT_WORKSPACE_SNAPSHOT,
  PHASE_ORDER,
} from "./store.js";
import {
  CANONICAL_EDITION_LANGUAGES,
  SOURCE_PRESET_CODES as DEFAULT_SOURCE_PRESET_CODES,
  formatEditionLanguageLabel,
  formatSourceLanguageLabel,
  normalizePrimaryLanguage,
} from "../../../i18n/languages.js";
import { configuredAudioLanguages } from "../audioVersions.js";

const EMPTY_ARRAY = Object.freeze([]);
const EMPTY_DATASET = Object.freeze({});

function identityTranslator(source, params) {
  const text = String(source ?? "");
  if (!params || typeof params !== "object") return text;
  return text.replace(/\{([a-zA-Z0-9_]+)\}/g, (match, key) => {
    if (Object.prototype.hasOwnProperty.call(params, key)) {
      const val = params[key];
      if (val !== undefined && val !== null) return String(val);
    }
    return match;
  });
}

function resolveHelpers(helpers = {}) {
  const t = typeof helpers.t === "function" ? helpers.t : identityTranslator;
  const uiNumber =
    typeof helpers.uiNumber === "function"
      ? helpers.uiNumber
      : (v) => String(v ?? "");
  const formatDurationMs =
    typeof helpers.formatDurationMs === "function" ? helpers.formatDurationMs : () => "";
  const formatWordCount =
    typeof helpers.formatWordCount === "function" ? helpers.formatWordCount : () => "";
  const shortProjectCode =
    typeof helpers.shortProjectCode === "function"
      ? helpers.shortProjectCode
      : (title) => String(title || "BOOK");
  const describeScope =
    typeof helpers.describeScope === "function" ? helpers.describeScope : () => "";
  const formatTimeShort =
    typeof helpers.formatTimeShort === "function" ? helpers.formatTimeShort : () => "";
  const labels = helpers.labels || {};
  const uiLocale =
    typeof helpers.uiLocale === "function" ? helpers.uiLocale : () => "";
  return {
    t,
    uiLocale,
    uiNumber,
    formatDurationMs,
    formatWordCount,
    shortProjectCode,
    describeScope,
    formatTimeShort,
    labels,
  };
}

export function deriveReadinessViewModel(status, helpers = {}) {
  if (!status || !status.readiness) {
    return DEFAULT_WORKSPACE_SNAPSHOT.readiness;
  }
  const { t, uiNumber } = resolveHelpers(helpers);
  const r = status.readiness;
  const stateCls = !r.all_configured
    ? "state-missing"
    : r.all_verified
      ? "state-verified"
      : "state-configured";
  const uploadHintText = status.max_upload_mb
    ? t("Hỗ trợ .epub và .pdf có lớp văn bản (tối đa {mb} MB).", {
        mb: uiNumber(status.max_upload_mb),
      })
    : "";
  return Object.freeze({
    dotClass: `status-dot rail-status-dot ${stateCls}`,
    mobileDotClass: `status-dot ${stateCls}`,
    uploadHintText,
  });
}

export function deriveDrawersViewModel(activeDrawer) {
  const normalized =
    activeDrawer === "library" || activeDrawer === "output" ? activeDrawer : null;
  const isLib = normalized === "library";
  const isOut = normalized === "output";
  const hasDrawer = isLib || isOut;
  return Object.freeze({
    activeDrawer: normalized,
    backdropHidden: !hasDrawer,
    libraryOpen: isLib,
    outputOpen: isOut,
    railExpanded: isLib ? "true" : "false",
    outputExpanded: isOut ? "true" : "false",
    backgroundInert: hasDrawer,
    libraryInert: isOut,
    outputInert: isLib,
  });
}

export function deriveProjectRailViewModel(
  {
    projects = [],
    selectedProjectId = null,
    pendingProjectId = null,
    projectDetail = null,
    handlers = {},
  } = {},
  helpers = {},
) {
  const { t, shortProjectCode } = resolveHelpers(helpers);
  const committedProjectId = projectDetail
    ? projectDetail.id
    : pendingProjectId
      ? null
      : selectedProjectId;
  const pendingId =
    pendingProjectId && pendingProjectId !== committedProjectId
      ? pendingProjectId
      : null;

  const list = Array.isArray(projects) ? projects : [];
  const items = Object.freeze(
    list.map((item) => {
      const displayTitle = item.title || item.id;
      const isSelected = item.id === committedProjectId;
      const isPending = item.id === pendingId;
      return Object.freeze({
        id: item.id,
        displayTitle,
        code: shortProjectCode(displayTitle),
        titleAttr: isSelected
          ? t("{title} — Đang mở (bấm để tải lại)", { title: displayTitle })
          : displayTitle,
        isSelected,
        isPending,
        jobActive: Boolean(item.job_active),
      });
    }),
  );

  return Object.freeze({
    items,
    handlers: Object.freeze({
      onSelectProject: handlers.onSelectProject || null,
      bindContextTriggers: handlers.bindContextTriggers || null,
      resolveContextTarget: handlers.resolveContextTarget || null,
      onFocusNode: handlers.onFocusNode || null,
    }),
  });
}

export function deriveChapterListViewModel(
  {
    detail = null,
    activeChapter = null,
    revealedChapterActionKey = "",
    buildChapterScopeKey,
    buildChapterInclusionDescriptor,
    formatChapterMeta,
    handlers = {},
  } = {},
  helpers = {},
) {
  const { t } = resolveHelpers(helpers);
  if (!detail) {
    return Object.freeze({
      chapters: EMPTY_ARRAY,
      chapterHandlers: Object.freeze({
        onActivateChapter: handlers.onActivateChapter || null,
        onToggleInclusion: handlers.onToggleInclusion || null,
        onFocusNode: handlers.onFocusNode || null,
      }),
    });
  }

  const chapters = Array.isArray(detail.chapters) ? detail.chapters : [];
  const activeId = activeChapter ? activeChapter.id : null;
  const excludedBadgeText = t("Đã bỏ qua");

  const items = Object.freeze(
    chapters.map((ch) => {
      const scopeKey =
        typeof buildChapterScopeKey === "function"
          ? buildChapterScopeKey(detail, ch.id)
          : `${detail.id}|1|all|${ch.id}`;
      const isCurrent = activeId !== null && ch.id === activeId;
      const isExcluded = ch.included === false;
      const showInclusionBar = Boolean(
        isCurrent && (isExcluded || revealedChapterActionKey === scopeKey),
      );
      const inclusion =
        typeof buildChapterInclusionDescriptor === "function"
          ? buildChapterInclusionDescriptor(detail, ch)
          : Object.freeze({});
      const metaText =
        typeof formatChapterMeta === "function" ? formatChapterMeta(ch) : "";

      return Object.freeze({
        id: ch.id,
        scopeKey,
        isCurrent,
        isExcluded,
        numText: t("Chương {index}", { index: ch.index }),
        excludedBadgeText,
        blockerTitle: ch.blocker ? ch.blocker.message || t("Cần kiểm tra") : null,
        title: ch.title,
        metaText,
        showInclusionBar,
        inclusion: Object.freeze({ ...inclusion }),
      });
    }),
  );

  return Object.freeze({
    chapters: items,
    chapterHandlers: Object.freeze({
      onActivateChapter: handlers.onActivateChapter || null,
      onToggleInclusion: handlers.onToggleInclusion || null,
      onFocusNode: handlers.onFocusNode || null,
    }),
  });
}

export function deriveVolumeAndChaptersViewModel(
  {
    detail = null,
    activeChapter = null,
    busyUpload = false,
    revealedChapterActionKey = "",
    parsePositiveVolumeId,
    buildChapterScopeKey,
    buildChapterInclusionDescriptor,
    formatChapterMeta,
    handlers = {},
  } = {},
  helpers = {},
) {
  const { t } = resolveHelpers(helpers);
  if (!detail) {
    return Object.freeze({
      appendDisabled: true,
      volumeOptions: EMPTY_ARRAY,
      volumeValue: "",
      volumeDisabled: true,
      chapterListEmptyHidden: false,
      chapterListEmptyText: t("Chọn hoặc tạo dự án để xem danh sách chương."),
      chapters: EMPTY_ARRAY,
      chapterHandlers: Object.freeze({
        onActivateChapter: handlers.onActivateChapter || null,
        onToggleInclusion: handlers.onToggleInclusion || null,
        onFocusNode: handlers.onFocusNode || null,
      }),
    });
  }

  const jobActive = Boolean(detail.job && detail.job.active);
  const volumes = Array.isArray(detail.volumes) ? detail.volumes : [];
  const volumeOptions = Object.freeze(
    volumes.map((vol) =>
      Object.freeze({
        value: String(vol.id),
        label:
          volumes.length === 1
            ? t("Tập {id}", { id: vol.id })
            : t("Tập {id}: {title}", { id: vol.id, title: vol.title }),
      }),
    ),
  );
  const selectedVolId =
    typeof parsePositiveVolumeId === "function"
      ? parsePositiveVolumeId(detail.selected_volume_id)
      : null;
  const hasSelectedVol =
    selectedVolId !== null && volumes.some((v) => v && v.id === selectedVolId);
  const volumeValue = hasSelectedVol
    ? String(selectedVolId)
    : detail.selected_volume_id === null && volumes.length === 1 && volumes[0]
      ? String(volumes[0].id)
      : "";

  const chapters = Array.isArray(detail.chapters) ? detail.chapters : [];
  const chapterListEmptyHidden = chapters.length > 0;
  const chapterListEmptyText =
    chapters.length === 0
      ? t("Chưa có chương nào trong phạm vi này.")
      : t("Chọn hoặc tạo dự án để xem danh sách chương.");

  const listSlice = deriveChapterListViewModel(
    {
      detail,
      activeChapter,
      revealedChapterActionKey,
      buildChapterScopeKey,
      buildChapterInclusionDescriptor,
      formatChapterMeta,
      handlers,
    },
    helpers,
  );

  return Object.freeze({
    appendDisabled: Boolean(jobActive || busyUpload),
    volumeOptions,
    volumeValue,
    volumeDisabled: Boolean(jobActive || volumes.length === 0),
    chapterListEmptyHidden,
    chapterListEmptyText,
    chapters: listSlice.chapters,
    chapterHandlers: listSlice.chapterHandlers,
  });
}

export function deriveRunsPickerViewModel(
  { detail = null, runsPayload = null, busyUpload = false } = {},
  helpers = {},
) {
  const { t } = resolveHelpers(helpers);
  const runs = runsPayload && Array.isArray(runsPayload.runs) ? runsPayload.runs : [];
  if (!detail || runs.length <= 1) {
    return Object.freeze({
      runPickerHidden: true,
      runOptions: EMPTY_ARRAY,
      runValue: "",
      runDisabled: false,
    });
  }
  const runOptions = Object.freeze(
    runs.map((r) => {
      const tags = [];
      if (r.main) tags.push(t("chính"));
      if (r.active) tags.push(t("đang mở"));
      return Object.freeze({
        value: String(r.number),
        label: tags.length
          ? t("Bản #{number} ({tags})", { number: r.number, tags: tags.join(", ") })
          : t("Bản #{number}", { number: r.number }),
      });
    }),
  );
  return Object.freeze({
    runPickerHidden: false,
    runOptions,
    runValue: String(runsPayload.active_run_number || detail.active_run_number || 1),
    runDisabled: Boolean((detail.job && detail.job.active) || busyUpload),
  });
}

export function deriveReaderTitle(detail, chapter, helpers = {}) {
  if (!detail) return "Story Audiobook";
  const { t } = resolveHelpers(helpers);
  if (chapter) {
    return t("{project} - Tập {volume} Chương {chapter}", {
      project: detail.title,
      volume: chapter.volume_id,
      chapter: chapter.index,
    });
  }
  return detail.title || "Story Audiobook";
}

export function deriveReaderSubtitleViewModel(
  {
    detail = null,
    chapter = null,
    revealedChapterActionKey = "",
    buildChapterScopeKey,
    onToggleChapterInclusionBar = null,
  } = {},
  helpers = {},
) {
  const { t, formatDurationMs, describeScope } = resolveHelpers(helpers);
  if (!detail) {
    return Object.freeze({
      subtitlePublished: true,
      subtitle: Object.freeze({
        hasChapter: false,
        text: t("Nhập tệp EPUB hoặc PDF cục bộ để bắt đầu."),
        durationText: "",
        projectId: "",
        chapterId: "",
        chapterText: "",
        titleAttr: "",
        expanded: false,
      }),
      onToggleChapterInclusionBar: null,
    });
  }
  if (!chapter) {
    return Object.freeze({
      subtitlePublished: true,
      subtitle: Object.freeze({
        hasChapter: false,
        text: describeScope(detail, detail.selected_volume_id),
        durationText: "",
        projectId: "",
        chapterId: "",
        chapterText: "",
        titleAttr: "",
        expanded: false,
      }),
      onToggleChapterInclusionBar: null,
    });
  }
  const dur = formatDurationMs(chapter.duration_ms);
  const chapterText = t("Chương {index}: {title}", {
    index: chapter.index,
    title: chapter.title,
  });
  const key =
    typeof buildChapterScopeKey === "function"
      ? buildChapterScopeKey(detail, chapter.id)
      : "";
  const expanded = Boolean(
    chapter.included === false || (key && revealedChapterActionKey === key),
  );
  return Object.freeze({
    subtitlePublished: true,
    subtitle: Object.freeze({
      hasChapter: true,
      text: "",
      durationText: dur || "",
      projectId: detail.id,
      chapterId: chapter.id,
      chapterText,
      titleAttr: t("Bấm để hiện tùy chọn bỏ qua hoặc đưa chương vào lại"),
      expanded,
    }),
    onToggleChapterInclusionBar,
  });
}

export function deriveReaderChapterInclusionViewModel(
  {
    detail = null,
    chapter = null,
    revealedChapterActionKey = "",
    buildChapterScopeKey,
    buildChapterInclusionDescriptor,
  } = {},
  helpers = {},
) {
  const { t } = resolveHelpers(helpers);
  if (!detail || !chapter) {
    return Object.freeze({
      hidden: true,
      excludedPillHidden: true,
      excludedPillText: t("Đã bỏ qua"),
      isRestore: false,
      label: t("Bỏ qua chương"),
      disabled: false,
      ariaLabel: undefined,
      title: undefined,
      dataset: EMPTY_DATASET,
    });
  }

  const key =
    typeof buildChapterScopeKey === "function"
      ? buildChapterScopeKey(detail, chapter.id)
      : "";
  const isExcluded = chapter.included === false;
  const isVisible = Boolean(isExcluded || (key && revealedChapterActionKey === key));
  const desc =
    isVisible && typeof buildChapterInclusionDescriptor === "function"
      ? buildChapterInclusionDescriptor(detail, chapter)
      : null;

  return Object.freeze({
    hidden: !isVisible,
    excludedPillHidden: !isExcluded,
    excludedPillText: t("Đã bỏ qua"),
    isRestore: Boolean(desc ? desc.isExcluded : isExcluded),
    label: desc ? desc.label : t("Bỏ qua chương"),
    disabled: Boolean(desc && desc.disabled),
    ariaLabel: desc ? desc.ariaLabel : undefined,
    title: desc ? desc.title : undefined,
    dataset: desc
      ? Object.freeze({
          projectId: desc.projectId,
          chapterId: desc.chapterId,
          runNumber: desc.runNumber,
          volumeId: desc.volumeId,
          scopeVolumeId: desc.scopeVolumeId,
          nextIncludedStr: desc.nextIncludedStr,
          chapterTitle: desc.chapterTitle,
        })
      : EMPTY_DATASET,
  });
}

function classifyEditionSource(edition) {
  const rawSrc =
    edition && typeof edition.source_language === "string"
      ? edition.source_language.trim()
      : "";
  const lowerSrc = rawSrc.toLowerCase();
  const isUnknownSrc = !rawSrc || lowerSrc === "unknown" || lowerSrc === "und";
  const mixedSource = Boolean(edition && edition.mixed_source_languages);
  const confirmationRequired = Boolean(edition && edition.source_confirmation_required === true);
  const confirmed = Boolean(
    !confirmationRequired &&
    edition &&
    edition.source_confirmed !== false &&
    (!isUnknownSrc || mixedSource),
  );
  return { rawSrc, lowerSrc, isUnknownSrc, mixedSource, confirmed };
}

export function deriveEditionSourceControlsViewModel(
  {
    detail = null,
    edition = null,
    editionBusy = false,
    busyUpload = false,
    prevSourceBar = DEFAULT_WORKSPACE_SNAPSHOT.edition.sourceBar,
    draftSelectValue,
    draftCustomValue,
    isValidSourceBcp47,
  } = {},
  helpers = {},
) {
  if (!detail || !edition) return prevSourceBar;
  const { t } = resolveHelpers(helpers);
  const jobActive = Boolean(detail.job && detail.job.active);
  const controlsDisabled = Boolean(jobActive || editionBusy || busyUpload);
  const { lowerSrc, mixedSource, confirmed } = classifyEditionSource(edition);

  const selVal = String(
    draftSelectValue !== undefined ? draftSelectValue : prevSourceBar.selectValue || "",
  ).trim();
  const customVal = String(
    draftCustomValue !== undefined ? draftCustomValue : prevSourceBar.customInputValue || "",
  ).trim();
  const isCustom = selVal === "other";
  const validFn =
    typeof isValidSourceBcp47 === "function"
      ? isValidSourceBcp47
      : (raw) => Boolean(String(raw || "").trim());
  const resolvedCode = !selVal
    ? ""
    : isCustom
      ? validFn(customVal)
        ? customVal
        : ""
      : validFn(selVal)
        ? selVal
        : "";
  const sameConfirmed = Boolean(
    confirmed && !mixedSource && resolvedCode && resolvedCode.toLowerCase() === lowerSrc,
  );

  return Object.freeze({
    ...prevSourceBar,
    selectValue: selVal,
    selectDisabled: controlsDisabled,
    customInputHidden: !isCustom,
    customInputDisabled: controlsDisabled,
    customInputValue: customVal,
    confirmText: confirmed ? t("Cập nhật ngôn ngữ gốc") : t("Xác nhận ngôn ngữ gốc"),
    confirmDisabled: Boolean(controlsDisabled || !resolvedCode || sameConfirmed),
  });
}

export function deriveEditionBarViewModel(
  {
    detail = null,
    edition = null,
    editionBusy = false,
    busyUpload = false,
    editionSourceEditorOpen = false,
    editionAddOpen = false,
    editionAddLanguage = "",
    prevSourceBar = DEFAULT_WORKSPACE_SNAPSHOT.edition.sourceBar,
    draftSelectValue,
    draftCustomValue,
    forceResetSourceDraft = false,
    getEditionLanguage,
    getEditionLanguageLabel,
    getSourceLanguageLabel,
    isOriginalReadingEdition,
    detailNeedsRebuild,
    isValidSourceBcp47,
    sourcePresetCodes = DEFAULT_SOURCE_PRESET_CODES,
  } = {},
  helpers = {},
) {
  const { t, uiLocale } = resolveHelpers(helpers);
  const locale = uiLocale();
  const resolveEditionLabel =
    typeof getEditionLanguageLabel === "function"
      ? getEditionLanguageLabel
      : (code, fallback = "") => formatEditionLanguageLabel(code, { fallback, t, locale });
  const resolveSourceLabel =
    typeof getSourceLanguageLabel === "function"
      ? getSourceLanguageLabel
      : (code, fallback = "") => formatSourceLanguageLabel(code, { fallback, t, locale });
  if (!detail || !edition) {
    return Object.freeze({
      ...DEFAULT_WORKSPACE_SNAPSHOT.edition,
      hidden: true,
      sourceBar: Object.freeze({
        ...prevSourceBar,
        hidden: true,
        serverSource: "",
        serverScopeKey: "",
      }),
    });
  }

  const jobActive = Boolean(detail.job && detail.job.active);
  const controlsDisabled = Boolean(jobActive || editionBusy || busyUpload);
  const activeLang =
    (typeof getEditionLanguage === "function" ? getEditionLanguage(detail) : edition.language) ||
    "vi";
  const activeLangLabel = resolveEditionLabel(activeLang, edition.language_label || "");

  const rawAvail =
    Array.isArray(edition.available_languages) && edition.available_languages.length > 0
      ? edition.available_languages
      : CANONICAL_EDITION_LANGUAGES;
  const entries = [];
  const seen = new Set();
  for (const item of rawAvail) {
    const code =
      typeof item === "string"
        ? item.trim().toLowerCase()
        : item && typeof item.code === "string"
          ? item.code.trim().toLowerCase()
          : item && typeof item.language === "string"
            ? item.language.trim().toLowerCase()
            : "";
    if (!code || seen.has(code)) continue;
    seen.add(code);
    const explicitLabel =
      item && typeof item === "object" && typeof item.label === "string"
        ? item.label.trim()
        : "";
    const label = resolveEditionLabel(code, explicitLabel);
    entries.push(Object.freeze({ value: code, label }));
  }
  if (!seen.has(activeLang)) {
    entries.unshift(Object.freeze({ value: activeLang, label: activeLangLabel }));
  }
  const { rawSrc, lowerSrc, isUnknownSrc, mixedSource, confirmed } = classifyEditionSource(edition);
  const sourceLanguage = confirmed && !mixedSource ? normalizePrimaryLanguage(rawSrc) : "";
  const originalMode =
    typeof isOriginalReadingEdition === "function"
      ? Boolean(isOriginalReadingEdition(edition))
      : edition.mode === "original" || Boolean(sourceLanguage && activeLang === sourceLanguage);
  const versionLabel = (code, label) => {
    const original = code === activeLang ? originalMode : Boolean(sourceLanguage && code === sourceLanguage);
    return original
      ? t("{language} · Nguyên tác", { language: label })
      : t("{language} · Bản dịch", { language: label });
  };
  const configured = configuredAudioLanguages(edition);
  const configuredSet = new Set(configured);
  const languageOptions = Object.freeze(configured.map((code) => {
    const languageLabel = resolveEditionLabel(code, code === activeLang ? activeLangLabel : "");
    return Object.freeze({ value: code, languageLabel, label: versionLabel(code, languageLabel) });
  }));
  const addOptions = Object.freeze(entries.map((entry) => Object.freeze({
    ...entry,
    label: configuredSet.has(entry.value)
      ? t("{language} · Đã có", { language: entry.label })
      : versionLabel(entry.value, entry.label),
  })));
  const addValue = addOptions.some((entry) => entry.value === editionAddLanguage)
    ? editionAddLanguage
    : (addOptions.find((entry) => !configuredSet.has(entry.value)) || addOptions[0])?.value || "";
  const addLanguage = Object.freeze({
    hidden: !editionAddOpen,
    disabled: controlsDisabled,
    options: addOptions,
    value: addValue,
    submitDisabled: Boolean(controlsDisabled || !addValue),
    submitText: configuredSet.has(addValue) ? t("Mở bản đã có") : t("Thêm bản âm thanh"),
  });
  const modeBadge = Object.freeze({
    hidden: false,
    text: originalMode
      ? t("Đọc nguyên tác")
      : t("Dịch sang {language}", { language: activeLangLabel }),
    title: originalMode
      ? t("Giữ nguyên chính tả và chữ viết gốc; bỏ qua bước dịch.")
      : t("Dịch nội dung sang {language} cho bản sách nói này.", { language: activeLangLabel }),
    className: `edition-chip is-mode ${originalMode ? "is-original" : "is-translate"}`,
  });

  const needsRebuild =
    typeof detailNeedsRebuild === "function" ? Boolean(detailNeedsRebuild(detail)) : false;
  const rebuildPill = Object.freeze({
    hidden: !needsRebuild,
    text: t("Cần tạo lại"),
  });

  const controlsVisible = !confirmed || Boolean(editionSourceEditorOpen);

  const serverSelectVal = isUnknownSrc
    ? ""
    : sourcePresetCodes.has(lowerSrc)
      ? lowerSrc
      : "other";
  const serverCustomVal = serverSelectVal === "other" ? rawSrc : "";
  const serverScopeKey = `${detail.id || ""}:${detail.selected_volume_id ?? "all"}:${rawSrc}:${confirmed ? "1" : "0"}:${mixedSource ? "m" : "s"}`;
  const serverChanged =
    Boolean(forceResetSourceDraft) ||
    prevSourceBar.serverSource !== rawSrc ||
    prevSourceBar.serverScopeKey !== serverScopeKey ||
    prevSourceBar.hidden;

  const effectiveSelectVal = serverChanged
    ? serverSelectVal
    : draftSelectValue !== undefined
      ? String(draftSelectValue).trim()
      : prevSourceBar.selectValue;
  const effectiveCustomVal = serverChanged
    ? serverCustomVal
    : draftCustomValue !== undefined
      ? String(draftCustomValue)
      : prevSourceBar.customInputValue;

  const sourceLangLabel = resolveSourceLabel(rawSrc, edition.source_language_label || "");
  const statusText = confirmed
    ? mixedSource && isUnknownSrc
      ? t("Ngôn ngữ gốc: Nhiều ngôn ngữ theo từng tập")
      : t("Ngôn ngữ gốc của tập: {language}", { language: sourceLangLabel })
    : mixedSource
      ? t("Các tập có ngôn ngữ gốc khác nhau và còn tập chưa xác nhận. Chọn từng tập hoặc đặt chung trước khi chạy.")
      : t("Chưa rõ ngôn ngữ gốc của tập này. Chọn và xác nhận trước khi chạy.");

  const baseSourceBar = {
    hidden: false,
    className: `edition-source-row ${confirmed ? "is-confirmed" : "is-unconfirmed"}${controlsVisible ? " is-editing" : ""}`,
    statusText,
    editToggleHidden: !confirmed,
    editToggleDisabled: controlsDisabled,
    editToggleText: editionSourceEditorOpen ? t("Đóng") : t("Đổi"),
    editToggleExpanded: String(Boolean(editionSourceEditorOpen)),
    editToggleAriaLabel: editionSourceEditorOpen
      ? t("Đóng tùy chọn ngôn ngữ gốc")
      : t("Đổi ngôn ngữ gốc của tập"),
    controlsHidden: !controlsVisible,
    selectValue: effectiveSelectVal,
    selectDisabled: controlsDisabled,
    serverSource: rawSrc,
    serverScopeKey,
    serverSourceVersion: serverChanged
      ? (prevSourceBar.serverSourceVersion || 0) + 1
      : prevSourceBar.serverSourceVersion || 0,
    customInputHidden: effectiveSelectVal !== "other",
    customInputDisabled: controlsDisabled,
    customInputValue: effectiveCustomVal,
    confirmVariant: confirmed ? "secondary" : "primary",
    confirmText: confirmed ? t("Cập nhật ngôn ngữ gốc") : t("Xác nhận ngôn ngữ gốc"),
    confirmDisabled: false,
  };

  const sourceBar = deriveEditionSourceControlsViewModel(
    {
      detail,
      edition,
      editionBusy,
      busyUpload,
      prevSourceBar: baseSourceBar,
      draftSelectValue: effectiveSelectVal,
      draftCustomValue: effectiveCustomVal,
      isValidSourceBcp47,
    },
    helpers,
  );

  return Object.freeze({
    hidden: false,
    languageOptions,
    languageValue: activeLang,
    languageDisabled: controlsDisabled,
    addLanguage,
    modeBadge,
    rebuildPill,
    sourceBar,
  });
}

export function derivePhaseTabsViewModel(
  { detail = null, classifyPhaseVisualStatus, describePhaseBadge } = {},
  helpers = {},
) {
  const { t, uiNumber, labels } = resolveHelpers(helpers);
  const shortLabels = (labels && labels.PHASE_SHORT_LABELS) || {};
  const panelLabels = (labels && labels.PHASE_PANEL_LABELS) || {};
  const byId = new Map(
    (detail && Array.isArray(detail.phases) ? detail.phases : [])
      .filter((p) => p && p.id)
      .map((p) => [p.id, p]),
  );

  const order = visiblePhaseOrder(detail);
  const tabs = Object.freeze(
    order.map((pid, index) => {
      const phase = byId.get(pid) || null;
      const visualStatus =
        typeof classifyPhaseVisualStatus === "function"
          ? classifyPhaseVisualStatus(phase)
          : "pending";
      const badge =
        typeof describePhaseBadge === "function"
          ? describePhaseBadge(phase, visualStatus)
          : "";
      const fallbackTab = DEFAULT_PHASE_TABS.find((tab) => tab.value === pid);
      const shortLabel = shortLabels[pid] || (fallbackTab ? fallbackTab.label : pid);
      const fullLabel = order.length === PHASE_ORDER.length
        ? panelLabels[pid] || phase?.label || shortLabel
        : `${uiNumber(index + 1)}. ${shortLabel}`;
      const ariaLabel = t("{label} — {badge}", { label: shortLabel, badge });
      const title = phase
        ? t("{label} — {badge} ({done}/{total})", {
            label: fullLabel,
            badge,
            done: uiNumber(phase.done_units || 0),
            total: uiNumber(phase.total_units || 0),
          })
        : shortLabel;
      return Object.freeze({
        value: pid,
        label: shortLabel,
        visualStatus,
        badge,
        ariaLabel,
        title,
      });
    }),
  );

  return Object.freeze({
    stripLabel: tabs.length === 4 ? t("Tiến trình 4 bước") : t("Tiến trình 5 bước"),
    tabs,
  });
}

export function derivePhasePanelsViewModel(
  {
    detail = null,
    selectedPhaseId = PHASE_ORDER[0],
    buildPhaseScopeKey,
    classifyPhaseVisualStatus,
    describePhaseBadge,
    describePhaseCounts,
    describePhaseDetailText,
    resolvePhaseRerunAction,
    onRerunPhase,
    resolvePhaseFromHereAction,
    onRerunFromPhase,
  } = {},
  helpers = {},
) {
  if (!detail || !Array.isArray(detail.phases) || detail.phases.length === 0) {
    return DEFAULT_PHASE_PANELS;
  }
  const { labels } = resolveHelpers(helpers);
  const shortLabels = (labels && labels.PHASE_SHORT_LABELS) || {};
  const panelLabels = (labels && labels.PHASE_PANEL_LABELS) || {};
  const order = visiblePhaseOrder(detail);
  const activeId = order.includes(selectedPhaseId) ? selectedPhaseId : order[0];
  const phase = detail.phases.find((p) => p && p.id === activeId) || null;
  const scopeKey = typeof buildPhaseScopeKey === "function" ? buildPhaseScopeKey(detail) : "";

  const panels = {};
  for (const pid of PHASE_ORDER) {
    const defaultPanel = DEFAULT_PHASE_PANELS[pid];
    const isActive = pid === activeId;
    if (!isActive) {
      panels[pid] = Object.freeze({
        phase: pid,
        hidden: true,
        ariaLabel: defaultPanel ? defaultPanel.ariaLabel : pid,
        ariaLabelledBy: undefined,
        viewProps: null,
      });
      continue;
    }

    const visualStatus =
      typeof classifyPhaseVisualStatus === "function"
        ? classifyPhaseVisualStatus(phase)
        : "pending";
    const badgeText =
      typeof describePhaseBadge === "function"
        ? describePhaseBadge(phase, visualStatus)
        : "";
    const countsText =
      phase && typeof describePhaseCounts === "function"
        ? describePhaseCounts(phase, detail)
        : "";
    const detailText =
      typeof describePhaseDetailText === "function"
        ? describePhaseDetailText(phase, detail)
        : "";
    const headingText = order.length === PHASE_ORDER.length
      ? panelLabels[pid] || phase?.label || shortLabels[pid] || pid
      : `${order.indexOf(pid) + 1}. ${shortLabels[pid] || pid}`;
    const headingId = `phase-panel-heading-${pid}`;
    const rerunAction =
      typeof resolvePhaseRerunAction === "function"
        ? resolvePhaseRerunAction(phase, detail, pid, headingText)
        : null;
    const fromPhaseAction =
      typeof resolvePhaseFromHereAction === "function"
        ? resolvePhaseFromHereAction(phase, detail, pid, headingText)
        : null;

    panels[pid] = Object.freeze({
      phase: pid,
      hidden: false,
      ariaLabel: undefined,
      ariaLabelledBy: headingId,
      viewProps: Object.freeze({
        phaseId: pid,
        headingId,
        headingText,
        visualStatus,
        badgeText,
        countsText,
        detailText,
        rerunAction: rerunAction ? Object.freeze({ ...rerunAction }) : null,
        onRerun:
          typeof onRerunPhase === "function"
            ? (event) => onRerunPhase(pid, scopeKey, event)
            : undefined,
        fromPhaseAction: fromPhaseAction ? Object.freeze({ ...fromPhaseAction }) : null,
        onRerunFromPhase:
          typeof onRerunFromPhase === "function"
            ? (event) => onRerunFromPhase(pid, scopeKey, event)
            : undefined,
      }),
    });
  }

  return Object.freeze(panels);
}

export function derivePhaseProgressLabels(phaseId, helpers = {}, detail = null) {
  const { t, labels } = resolveHelpers(helpers);
  const progressLabels = (labels && labels.PHASE_PROGRESS_LABELS) || {};
  const shortLabels = (labels && labels.PHASE_SHORT_LABELS) || {};
  const safeId = PHASE_ORDER.includes(phaseId) ? phaseId : PHASE_ORDER[0];
  return Object.freeze({
    progressLabel:
      (visiblePhaseOrder(detail).length === 5 && progressLabels[safeId]) ||
      t("Tiến độ bước {label}", { label: shortLabels[safeId] || safeId }),
    progressDoneLabel: t("Hoàn tất ✓"),
  });
}

export function deriveAudioFolderViewModel(
  { detail = null, busyUpload = false, folderOpenBusy = false } = {},
  helpers = {},
) {
  const { t } = resolveHelpers(helpers);
  if (!detail) {
    return Object.freeze({
      disabled: true,
      title: t("Chọn dự án có tệp MP3 để mở thư mục cục bộ."),
      ariaLabel: t("Mở thư mục MP3 cục bộ (chưa chọn dự án)"),
    });
  }
  const folderInfo = detail.audio_folder;
  const hasAudioFolder = folderInfo
    ? Boolean(folderInfo.available)
    : Boolean(
        (detail.merged_audio &&
          (detail.merged_audio.available || detail.merged_audio.all_scope_available)) ||
          (detail.stats &&
            (Number(detail.stats.chapter_audio_chapters || 0) > 0 ||
              Number(detail.stats.current_audio_chapters || 0) > 0)),
      );
  const mp3Count = folderInfo ? Number(folderInfo.mp3_count || 0) : 0;
  const disabled = !hasAudioFolder || Boolean(busyUpload || folderOpenBusy);
  if (hasAudioFolder) {
    const label =
      mp3Count > 0
        ? t("Mở thư mục MP3 cục bộ của dự án hiện tại ({count} tệp MP3)", {
            count: mp3Count,
          })
        : t("Mở thư mục MP3 cục bộ của dự án hiện tại");
    return Object.freeze({
      disabled,
      title: label,
      ariaLabel: label,
    });
  }
  return Object.freeze({
    disabled,
    title: t("Dự án chưa có tệp MP3 nào. Hoàn tất bước 4 (Tạo audio) để tạo MP3."),
    ariaLabel: t("Mở thư mục MP3 cục bộ (chưa có tệp MP3)"),
  });
}

export function deriveMergedActionsViewModel(
  { detail = null, mergedDesc = null, m4bBusy = false } = {},
  helpers = {},
) {
  const { t } = resolveHelpers(helpers);
  if (!detail) {
    return Object.freeze({
      containerHidden: true,
      downloadHidden: true,
      downloadHref: undefined,
      downloadAttr: undefined,
      downloadText: t("Tải tệp MP3 gộp"),
      downloadAriaLabel: undefined,
      downloadTitle: undefined,
      downloadDataset: EMPTY_DATASET,
      m4bHidden: true,
      m4bDisabled: false,
      m4bText: t("Xuất M4B"),
      m4bAriaLabel: undefined,
      m4bTitle: undefined,
      m4bDataset: EMPTY_DATASET,
      playHidden: true,
      playText: t("Nghe tệp MP3 gộp"),
      playDataset: EMPTY_DATASET,
    });
  }

  const showMergedDownload = Boolean(mergedDesc && mergedDesc.downloadUrl);
  const showMergedListen = Boolean(
    mergedDesc &&
      mergedDesc.streamUrl &&
      (mergedDesc.isWholeBookFallback ||
        (detail.stats && detail.stats.merged_only_chapters > 0)),
  );

  const langLabel = (mergedDesc && mergedDesc.editionLanguageLabel) || "";
  const downloadText = showMergedDownload
    ? langLabel
      ? t("Tải MP3 gộp · {language} ({scope})", {
          language: langLabel,
          scope: mergedDesc.scopeLabel,
        })
      : t("Tải MP3 gộp ({scope})", { scope: mergedDesc.scopeLabel })
    : t("Tải tệp MP3 gộp");
  const downloadAria = showMergedDownload
    ? langLabel
      ? t("Tải tệp MP3 gộp · {language} ({scope})", {
          language: langLabel,
          scope: mergedDesc.scopeLabel,
        })
      : t("Tải tệp MP3 gộp ({scope})", { scope: mergedDesc.scopeLabel })
    : undefined;

  const m4bText = showMergedDownload
    ? langLabel
      ? t("Xuất M4B · {language} ({scope})", {
          language: langLabel,
          scope: mergedDesc.scopeLabel,
        })
      : t("Xuất M4B ({scope})", { scope: mergedDesc.scopeLabel })
    : t("Xuất M4B");
  const m4bAria = showMergedDownload
    ? langLabel
      ? t("Xuất sách nói M4B · {language} ({scope})", {
          language: langLabel,
          scope: mergedDesc.scopeLabel,
        })
      : t("Xuất sách nói M4B ({scope})", { scope: mergedDesc.scopeLabel })
    : undefined;

  const playText = showMergedListen
    ? langLabel
      ? t("Nghe MP3 gộp · {language} ({scope})", {
          language: langLabel,
          scope: mergedDesc.scopeLabel,
        })
      : t("Nghe MP3 gộp ({scope})", { scope: mergedDesc.scopeLabel })
    : t("Nghe tệp MP3 gộp");

  const mergedDataset = showMergedDownload
    ? Object.freeze({
        mergedScope: mergedDesc.scope,
        audioRevision: mergedDesc.audioRevision,
        editionLanguage: mergedDesc.editionLanguage || "",
      })
    : EMPTY_DATASET;

  return Object.freeze({
    containerHidden: !(showMergedDownload || showMergedListen),
    downloadHidden: !showMergedDownload,
    downloadHref: showMergedDownload ? mergedDesc.downloadUrl : undefined,
    downloadAttr: showMergedDownload ? mergedDesc.filename || "" : undefined,
    downloadText,
    downloadAriaLabel: downloadAria,
    downloadTitle: downloadAria,
    downloadDataset: mergedDataset,
    m4bHidden: !showMergedDownload,
    m4bDisabled: Boolean(m4bBusy),
    m4bText,
    m4bAriaLabel: m4bAria,
    m4bTitle: m4bAria,
    m4bDataset: mergedDataset,
    playHidden: !showMergedListen,
    playText,
    playDataset: showMergedListen
      ? Object.freeze({
          mergedScope: mergedDesc.scope,
          audioRevision: mergedDesc.audioRevision,
          editionLanguage: mergedDesc.editionLanguage || "",
        })
      : EMPTY_DATASET,
  });
}

export function derivePreviousExportViewModel(
  { detail = null, prevDesc = null, needsRebuild = false } = {},
  helpers = {},
) {
  const { t } = resolveHelpers(helpers);
  if (!detail || !prevDesc) {
    return Object.freeze({
      hidden: true,
      badgeText: t("Bản xuất trước"),
      rebuildNoteHidden: true,
      rebuildNoteText: t("Cần tạo lại"),
      captionHidden: true,
      captionText: "",
      playHidden: true,
      playText: t("Nghe bản xuất trước"),
      downloadHidden: true,
      downloadHref: undefined,
      downloadAttr: undefined,
      downloadText: t("Tải bản xuất trước"),
      downloadAriaLabel: undefined,
      downloadTitle: undefined,
      downloadDataset: EMPTY_DATASET,
    });
  }

  const badgeText = prevDesc.languageLabel
    ? t("Bản xuất trước · {language}", { language: prevDesc.languageLabel })
    : t("Bản xuất trước");
  const captionText = needsRebuild
    ? t("Nội dung hoặc giọng đã đổi — bản mới chỉ thay thế bản tải mặc định sau khi tạo và ghép lại.")
    : prevDesc.label || t("Giữ lại bản MP3 đã xuất gần nhất để nghe đối chiếu.");
  const canListen = Boolean(prevDesc.streamUrl);
  const playText =
    canListen && prevDesc.languageLabel
      ? t("Nghe bản xuất trước ({language})", { language: prevDesc.languageLabel })
      : t("Nghe bản xuất trước");
  const canDownload = Boolean(prevDesc.downloadUrl);
  const downloadLabel =
    canDownload && prevDesc.languageLabel
      ? t("Tải bản xuất trước ({language})", { language: prevDesc.languageLabel })
      : t("Tải bản xuất trước");

  return Object.freeze({
    hidden: false,
    badgeText,
    rebuildNoteHidden: !needsRebuild,
    rebuildNoteText: t("Cần tạo lại"),
    captionHidden: !captionText,
    captionText,
    playHidden: !canListen,
    playText,
    downloadHidden: !canDownload,
    downloadHref: canDownload ? prevDesc.downloadUrl : undefined,
    downloadAttr: canDownload ? prevDesc.filename || "" : undefined,
    downloadText: downloadLabel,
    downloadAriaLabel: canDownload ? downloadLabel : undefined,
    downloadTitle: canDownload ? downloadLabel : undefined,
    downloadDataset: canDownload
      ? Object.freeze({
          editionLanguage: prevDesc.language || "",
          previousExport: "1",
        })
      : EMPTY_DATASET,
  });
}

export function deriveJobStatusViewModel(
  {
    detail = null,
    nextBlockerInfo = null,
    primaryAction = null,
    isJobPausing,
    formatPausingStatusMessage,
    onRunSpeakerRepair,
    onOpenSettingsPage,
  } = {},
  helpers = {},
) {
  const { t, formatTimeShort } = resolveHelpers(helpers);
  if (!detail) {
    return Object.freeze({
      jobStatus: Object.freeze({
        hidden: true,
        className: "job-status-box",
        text: "",
        actionsHidden: true,
        actions: EMPTY_ARRAY,
        logsHidden: true,
        logs: EMPTY_ARRAY,
      }),
      hasVisibleDescription: false,
    });
  }

  const job = detail.job || {};
  const jobActive = Boolean(job.active);
  const pausing = typeof isJobPausing === "function" ? Boolean(isJobPausing(detail)) : false;
  const logs = Array.isArray(job.recent_logs) ? job.recent_logs : [];
  const dialogueIssues = Array.isArray(detail.dialogue_narrator_issues)
    ? detail.dialogue_narrator_issues
    : [];
  const action = primaryAction;

  let show = false;
  let tone = "";
  let text = "";
  const statusActions = [];

  if (jobActive) {
    show = true;
    text = pausing
      ? typeof formatPausingStatusMessage === "function"
        ? formatPausingStatusMessage(detail)
        : t("Đang chờ hoàn tất điểm an toàn để tạm dừng…")
      : job.message || t("Đang chạy nền…");
  } else if (job.status === "error" && (job.error || job.request_issues?.length)) {
    show = true;
    tone = "is-error";
    text = job.error || t("Yêu cầu AI thất bại");
  } else if (job.status === "uncertain") {
    show = true;
    tone = "is-warning";
    text =
      job.recovery_hint ||
      t("Có yêu cầu AI chưa rõ kết quả cần xác nhận trước khi gửi lại.");
  } else if (dialogueIssues.length > 0) {
    show = true;
    tone = "is-error";
    text = t("Có {count} đoạn thoại gắn SYS_NARRATOR tại {chapter}.", {
      count: dialogueIssues[0].count,
      chapter: dialogueIssues[0].chapter_title,
    });
    const chapterId = dialogueIssues[0].chapter_id;
    statusActions.push(
      Object.freeze({
        key: `repair-${chapterId}`,
        label: t("Sửa người nói"),
        onClick:
          typeof onRunSpeakerRepair === "function"
            ? () => onRunSpeakerRepair(detail.id, chapterId)
            : undefined,
      }),
    );
  } else if (
    action &&
    action.kind === "settings" &&
    action.blocker &&
    action.blocker.settings_tab
  ) {
    show = true;
    tone = "is-warning";
    text = action.blocker.message || action.desc || t("Thiếu cấu hình để tiếp tục.");
    const tab = action.blocker.settings_tab;
    statusActions.push(
      Object.freeze({
        key: `settings-action-${tab}`,
        label: action.blocker.label || t("Mở Cài đặt"),
        onClick:
          typeof onOpenSettingsPage === "function"
            ? (event) =>
                onOpenSettingsPage(tab, {
                  opener: event && event.currentTarget ? event.currentTarget : null,
                })
            : undefined,
      }),
    );
  } else if (
    nextBlockerInfo &&
    nextBlockerInfo.blocker &&
    nextBlockerInfo.blocker.settings_tab
  ) {
    show = true;
    tone = "is-warning";
    text = nextBlockerInfo.blocker.message || t("Thiếu cấu hình để tiếp tục.");
    const tab = nextBlockerInfo.blocker.settings_tab;
    statusActions.push(
      Object.freeze({
        key: `settings-next-${tab}`,
        label: t("Mở Cài đặt"),
        onClick:
          typeof onOpenSettingsPage === "function"
            ? (event) =>
                onOpenSettingsPage(tab, {
                  opener: event && event.currentTarget ? event.currentTarget : null,
                })
            : undefined,
      }),
    );
  } else if (
    action &&
    (action.kind === "unsupported" ||
      action.kind === "retry" ||
      action.kind === "blocked") &&
    action.desc
  ) {
    show = true;
    tone = "is-warning";
    text = action.desc;
  }

  const hasVisibleDescription = Boolean(show && text);
  if (!show) {
    return Object.freeze({
      jobStatus: Object.freeze({
        hidden: true,
        className: "job-status-box" + (tone ? ` ${tone}` : ""),
        text: "",
        actionsHidden: true,
        actions: EMPTY_ARRAY,
        logsHidden: true,
        logs: EMPTY_ARRAY,
      }),
      hasVisibleDescription: false,
    });
  }

  const logItems =
    logs.length > 0
      ? Object.freeze(
          logs.map((entry, idx) =>
            Object.freeze({
              key: `${entry && entry.at ? entry.at : ""}|${entry && entry.message ? entry.message : ""}|${idx}`,
              timeText: formatTimeShort(entry && entry.at),
              message: (entry && entry.message) || "",
            }),
          ),
        )
      : EMPTY_ARRAY;

  return Object.freeze({
    jobStatus: Object.freeze({
      hidden: false,
      className: "job-status-box" + (tone ? ` ${tone}` : ""),
      text,
      issues: !jobActive && Array.isArray(job.request_issues) ? job.request_issues : EMPTY_ARRAY,
      actionsHidden: statusActions.length === 0,
      actions: statusActions.length > 0 ? Object.freeze(statusActions) : EMPTY_ARRAY,
      logsHidden: logItems.length === 0,
      logs: logItems,
    }),
    hasVisibleDescription,
  });
}

export function deriveSidebarEditionEngineViewModel(
  {
    detail = null,
    edition = null,
    editionBusy = false,
    choices = [],
    normalizeTtsEngine,
    getTtsEngineLabel,
  } = {},
  helpers = {},
) {
  const { t } = resolveHelpers(helpers);
  const list = Array.isArray(choices) ? choices : [];
  if (!detail || !edition || list.length === 0) {
    return Object.freeze({
      editionEngineRowHidden: true,
      editionEngineOptions: EMPTY_ARRAY,
      editionEngineValue: "auto",
      editionEngineDisabled: false,
    });
  }
  const override =
    typeof edition.tts_engine_override === "string"
      ? edition.tts_engine_override.trim().toLowerCase()
      : "";
  const effective =
    typeof normalizeTtsEngine === "function"
      ? normalizeTtsEngine(edition.tts_engine || "")
      : String(edition.tts_engine || "").trim().toLowerCase();
  const effectiveLabel = effective
    ? (typeof getTtsEngineLabel === "function" ? getTtsEngineLabel(effective) : effective) ||
      effective
    : "";
  const autoLabel =
    !override && effectiveLabel
      ? t("Tự động ({engine})", { engine: effectiveLabel })
      : t("Tự động (theo ứng dụng)");
  const desiredVal = override && list.some((c) => c.id === override) ? override : "auto";
  const editionEngineOptions = Object.freeze([
    Object.freeze({ value: "auto", label: autoLabel }),
    ...list.map((ch) => Object.freeze({ value: ch.id, label: ch.label })),
  ]);
  return Object.freeze({
    editionEngineRowHidden: false,
    editionEngineOptions,
    editionEngineValue: desiredVal,
    editionEngineDisabled: Boolean(editionBusy || (detail.job && detail.job.active)),
  });
}

export function deriveVoicesHeading(detail, helpers = {}) {
  const { t, shortProjectCode } = resolveHelpers(helpers);
  if (!detail) return t("Giọng đọc");
  const shortName = detail.title ? shortProjectCode(detail.title) : "";
  return shortName ? t("Giọng đọc · {name}", { name: shortName }) : t("Giọng đọc");
}

export function deriveSidebarVoicesViewModel(
  {
    voicesData = null,
    hasProjectDetail = false,
    prevEmptyText = DEFAULT_WORKSPACE_SNAPSHOT.sidebarVoices.voicesEmptyText,
    onOpenVoiceDialog = null,
    voiceRoleLabel,
    describeSidebarRoleVoice,
    formatVoiceTraits,
  } = {},
  helpers = {},
) {
  const { t } = resolveHelpers(helpers);
  const roles = voicesData && Array.isArray(voicesData.roles) ? voicesData.roles : [];
  const voicesEmptyHidden = roles.length > 0;
  const voicesEmptyText =
    roles.length === 0 && hasProjectDetail
      ? t("Chưa có nhân vật. Chạy bước 1 (Phân tích) để nhận diện nhân vật.")
      : prevEmptyText;

  if (roles.length === 0) {
    return Object.freeze({
      voicesEmptyHidden,
      voicesEmptyText,
      rows: EMPTY_ARRAY,
      onOpenVoiceDialog: null,
    });
  }

  const rows = Object.freeze(
    roles.map((item) => {
      const roleLabel =
        typeof voiceRoleLabel === "function"
          ? voiceRoleLabel(item)
          : item.label || item.role;
      const voiceInfo =
        typeof describeSidebarRoleVoice === "function"
          ? describeSidebarRoleVoice(item, voicesData)
          : { text: t("Chưa gán giọng"), tone: "unassigned", assignedValid: false };
      const traitsText =
        typeof formatVoiceTraits === "function" ? formatVoiceTraits(item) : "";
      const actionLabel = voiceInfo.assignedValid
        ? t("Đổi giọng")
        : t("Gán giọng", { count: 1 });
      const actionAria = voiceInfo.assignedValid
        ? t("Đổi giọng cho {name}", { name: roleLabel })
        : t("Gán giọng cho {name}", { name: roleLabel });
      return Object.freeze({
        role: item.role,
        roleLabel,
        avatarGender: item.role === "narrator" ? "narrator" : item.gender || "unknown",
        voiceText: voiceInfo.text,
        voiceTone: voiceInfo.tone,
        assignedValid: Boolean(voiceInfo.assignedValid),
        traitsText,
        actionLabel,
        actionAria,
        rawItem: item,
      });
    }),
  );

  return Object.freeze({
    voicesEmptyHidden,
    voicesEmptyText,
    rows,
    onOpenVoiceDialog: typeof onOpenVoiceDialog === "function" ? onOpenVoiceDialog : null,
  });
}
