import { TTS_INSTALL_ENGINES } from "./constants.js";
import {
  patchSettingsPageModel,
  patchSettingsTtsModel,
} from "../settings/presentation/updaters.js";

export function createLocaleRefreshModule(ctx) {
  const { services, state, els, actions, core, notify } = ctx;

  function hasFetchApi() {
    if (services && typeof services.fetch === "function") return true;
    const win = core.getWin();
    if (win && typeof win.fetch === "function") return true;
    return typeof fetch === "function";
  }

  function getCurrentUiLocale() {
    const i18n = core.studioI18n();
    if (i18n && typeof i18n.locale === "string" && i18n.locale) {
      return i18n.locale;
    }
    if (i18n && typeof i18n.getLocale === "function") {
      const loc = i18n.getLocale();
      if (loc) return String(loc);
    }
    return "vi";
  }

  function refreshOpenProjectDialogsForLocale() {
    // Project rename/delete dialog errors store localized descriptors in
    // `ctx.settingsPresentation` and re-render automatically on localeEpoch bump.
    if (ctx.settingsPresentation && typeof ctx.settingsPresentation.bumpLocaleEpoch === "function") {
      ctx.settingsPresentation.bumpLocaleEpoch(state.localeEpoch);
    }
  }

  function refreshModuleLocales() {
    const reader = core.readerApi();
    if (reader) {
      try {
        if (typeof reader.refreshLocale === "function") {
          reader.refreshLocale();
        } else if (typeof reader.onLocaleChange === "function") {
          reader.onLocaleChange();
        } else if (!state.projectDetail && typeof reader.renderEmptyLibrary === "function") {
          reader.renderEmptyLibrary((state.status && state.status.max_upload_mb) || 100);
        }
      } catch (_err) {
        // Keep Studio locale switch resilient if reader refresh throws.
      }
    }

    const player = core.playerApi();
    if (player) {
      try {
        if (typeof player.refreshLocale === "function") {
          player.refreshLocale();
        } else if (typeof player.onLocaleChange === "function") {
          player.onLocaleChange();
        }
      } catch (_err) {
        // Keep Studio locale switch resilient if player refresh throws.
      }
    }

    const translationMod = core.translationApi();
    if (translationMod) {
      try {
        if (typeof translationMod.refreshLocale === "function") {
          translationMod.refreshLocale();
        } else if (typeof translationMod.onLocaleChange === "function") {
          translationMod.onLocaleChange();
        }
      } catch (_err) {
        // Keep Studio locale switch resilient if translation view refresh throws.
      }
    }

    const voicesMod = core.voicesApi();
    if (voicesMod) {
      try {
        if (typeof voicesMod.refreshLocale === "function") {
          voicesMod.refreshLocale();
        } else if (typeof voicesMod.onLocaleChange === "function") {
          voicesMod.onLocaleChange();
        }
      } catch (_err) {
        // Keep Studio locale switch resilient if voices view refresh throws.
      }
    }
  }

  function rerenderOpenVoiceDialogLocalized(nextVoicesData = state.voicesData, { prevCatalogSig = null } = {}) {
    if (!els.voiceDialog || !els.voiceDialog.open || !state.pendingVoiceRole) return;
    const preservedVoiceId = (els.voiceDialogSelect && els.voiceDialogSelect.value) || "";
    const activeRole = state.pendingVoiceRole;
    actions.syncVoiceDialogContext(activeRole, nextVoicesData, { resetLock: false });
    const nextSig = actions.voiceDialogCatalogSignature(nextVoicesData);
    if (!nextSig || (prevCatalogSig !== null && nextSig !== prevCatalogSig)) {
      actions.populateVoiceDialogSelect(nextVoicesData, preservedVoiceId || activeRole.voice_id);
    }
    if (ctx.settingsPresentation && typeof ctx.settingsPresentation.bumpLocaleEpoch === "function") {
      ctx.settingsPresentation.bumpLocaleEpoch(state.localeEpoch);
    }
    actions.renderVoiceDialogTtsInstall(nextVoicesData);
  }

  function rerenderOpenSettingsPageLocalized() {
    if (!actions.isSettingsPageVisible()) return;
    if (state.settingsData) {
      actions.renderSettingsScopeHints();
      actions.renderSettingsReadiness(
        state.settingsData.readiness,
        state.settingsData.usage,
        state.settingsData.ffmpeg,
      );
    } else if (state.status) {
      const fallbackReadiness = (state.projectDetail && state.projectDetail.readiness) || state.status.readiness;
      actions.renderSettingsReadiness(fallbackReadiness, state.status.usage, null);
    }
    patchSettingsTtsModel(ctx.settingsPresentation, {
      guidance: actions.resolveTtsEngineGuidance(
        state.settingsData,
        actions.getSettingsDraftTtsEngine(),
      ),
    });
    actions.renderSettingsTtsInstall();
    actions.renderSettingsVoiceLibrary();
    if (ctx.settingsPresentation && typeof ctx.settingsPresentation.bumpLocaleEpoch === "function") {
      ctx.settingsPresentation.bumpLocaleEpoch(state.localeEpoch);
    }
  }

  function applyLocalizedSettingsRefresh(data, fetchEpoch) {
    if (!data || !actions.isSettingsPageVisible()) return;
    const prevProjectId = state.settingsProjectId;
    const prevRunNumber = actions.normalizePositiveRunNumber(state.settingsProjectRunNumber);
    const nextProjectId = data.project ? data.project.id : null;
    const nextRunNumber = actions.resolveSettingsProjectRunNumber(data, nextProjectId);
    const targetChanged = Boolean(
      prevProjectId !== nextProjectId ||
      (prevRunNumber !== null && nextRunNumber !== null && prevRunNumber !== nextRunNumber),
    );
    if (targetChanged) {
      actions.hydrateSettingsPage(data, {
        preferredTab: state.settingsTab,
        preserveScope: true,
        preserveDrafts: true,
        initialOpen: false,
        syncRoute: false,
      });
      return;
    }
    state.settingsData = data;
    state.settingsProjectId = nextProjectId;
    state.settingsProjectRunNumber = nextRunNumber;
    patchSettingsPageModel(ctx.settingsPresentation, {
      legacyMigrated: Boolean(data.migrated_from_legacy),
    });
    actions.renderSettingsScopeHints();
    const activeEngine = state.settingsTtsEngine || (els.settingsTtsEngine && els.settingsTtsEngine.value) || "vieneu";
    patchSettingsTtsModel(ctx.settingsPresentation, {
      guidance: actions.resolveTtsEngineGuidance(data, activeEngine),
    });
    actions.renderSettingsReadiness(data.readiness, data.usage, data.ffmpeg);
    const embeddedInstalls = (data.tts && data.tts.installs && typeof data.tts.installs === "object")
      ? data.tts.installs
      : null;
    const embeddedInstall = (data.tts && (data.tts.install || data.tts.tts_install)) || data.tts_install || null;
    if (embeddedInstalls) {
      for (const engKey of TTS_INSTALL_ENGINES) {
        if (embeddedInstalls[engKey] && typeof embeddedInstalls[engKey] === "object") {
          actions.ingestTtsInstallPayload(embeddedInstalls[engKey], {
            fallbackEngine: engKey,
            fromVoicesEpoch: fetchEpoch,
            fromLocaleRefresh: true,
          });
        }
      }
    } else if (embeddedInstall && typeof embeddedInstall === "object") {
      if (embeddedInstall.engine || embeddedInstall.state) {
        actions.ingestTtsInstallPayload(embeddedInstall, {
          fallbackEngine: activeEngine,
          fromVoicesEpoch: fetchEpoch,
          fromLocaleRefresh: true,
        });
      } else {
        for (const engKey of TTS_INSTALL_ENGINES) {
          if (embeddedInstall[engKey] && typeof embeddedInstall[engKey] === "object") {
            actions.ingestTtsInstallPayload(embeddedInstall[engKey], {
              fallbackEngine: engKey,
              fromVoicesEpoch: fetchEpoch,
              fromLocaleRefresh: true,
            });
          }
        }
      }
    }
    actions.renderSettingsTtsInstall();
  }

  function refreshLocalizedBackendReadOnly(reqSeq, requestedLocale, isStale) {
    if (state.disposed || !hasFetchApi()) return Promise.resolve();
    const reqOpts = { headers: { "X-Studio-Locale": requestedLocale } };
    const tasks = [];

    if (state.status) {
      tasks.push(
        actions.apiRequest("/api/status", reqOpts)
          .then((data) => {
            if (isStale() || !data) return;
            state.status = data;
            actions.renderGlobalReadiness();
            if (actions.isSettingsPageVisible() && !state.settingsData) {
              rerenderOpenSettingsPageLocalized();
            }
            if (!state.projectDetail) {
              const reader = core.readerApi();
              if (reader && typeof reader.renderEmptyLibrary === "function") {
                reader.renderEmptyLibrary((data && data.max_upload_mb) || 100);
              }
            }
          })
          .catch(() => {}),
      );
    }

    if (Array.isArray(state.projects) && state.projects.length > 0) {
      tasks.push(
        actions.apiRequest("/api/projects", reqOpts)
          .then((data) => {
            if (isStale() || !data) return;
            state.projects = Array.isArray(data.projects) ? data.projects : [];
            actions.renderProjectList();
          })
          .catch(() => {}),
      );
    }

    const detailSnap = state.projectDetail;
    const snapLoadSeq = state.loadRequestSeq;
    const snapVoicesSeq = state.voicesSeq;
    const snapInstallEpoch = state.ttsInstallMutationEpoch;
    const coveredInstallEngines = new Set();

    if (detailSnap && detailSnap.id && !state.scopeTransitioning) {
      const snapProjectId = detailSnap.id;
      const snapVolumeId = detailSnap.selected_volume_id;
      const snapRunNumber = detailSnap.active_run_number;
      const volQuery = actions.buildVolumeQuery(snapVolumeId, actions.getEditionLanguage(detailSnap));

      tasks.push(
        actions.apiRequest(`/api/projects/${encodeURIComponent(snapProjectId)}${volQuery}`, reqOpts)
          .then((freshDetail) => {
            if (isStale() || !freshDetail) return;
            if (state.loadRequestSeq !== snapLoadSeq) return;
            if (!state.projectDetail || state.projectDetail.id !== snapProjectId) return;
            if (state.selectedVolumeId !== snapVolumeId) return;
            if (snapRunNumber !== undefined && freshDetail.active_run_number !== snapRunNumber) return;

            state.projectDetail = freshDetail;
            state.lastJobPhase = freshDetail.job ? freshDetail.job.phase : null;
            state.lastJobStatus = freshDetail.job && typeof freshDetail.job.status === "string" ? freshDetail.job.status : "";
            state.lastJobId = freshDetail.job && typeof freshDetail.job.job_id === "string" ? freshDetail.job.job_id : "";
            state.lastJobChangedCount = freshDetail.job && Array.isArray(freshDetail.job.changed_chapter_ids)
              ? freshDetail.job.changed_chapter_ids.length
              : 0;
            state.lastJobProgressDone = freshDetail.job ? (Number(freshDetail.job.progress_done) || 0) : 0;
            state.lastJobProgressTotal = freshDetail.job ? (Number(freshDetail.job.progress_total) || 0) : 0;
            state.lastJobUpdatedAt = freshDetail.job && typeof freshDetail.job.updated_at === "string" ? freshDetail.job.updated_at : "";
            actions.reconcilePendingPause(freshDetail);
            notify();

            actions.renderVolumeAndChapters(freshDetail);
            const activeChapter = actions.getSelectedChapter(freshDetail);
            actions.renderReaderHeader(freshDetail, activeChapter, { liveProgress: false });
            actions.renderOutputPane(freshDetail);

            if (
              els.consentDialog &&
              els.consentDialog.open &&
              state.pendingConsent &&
              state.pendingConsent.projectId === freshDetail.id &&
              freshDetail.consent
            ) {
              state.pendingConsent.dataNotice = freshDetail.consent.data_notice || "";
              state.pendingConsent.costNotice = freshDetail.consent.cost_notice || "";
              actions.renderConsentDialogContent(state.pendingConsent);
            }
          })
          .catch(() => {}),
      );

      if (state.voicesData) {
        const activeVoiceEngine = actions.resolveActiveVoiceEngine(state.voicesData);
        if (activeVoiceEngine) coveredInstallEngines.add(activeVoiceEngine);
        tasks.push(
          actions.apiRequest(`/api/projects/${encodeURIComponent(snapProjectId)}/voices${volQuery}`, reqOpts)
            .then((freshVoices) => {
              if (isStale() || !freshVoices) return;
              if (state.voicesSeq !== snapVoicesSeq || state.loadRequestSeq !== snapLoadSeq) return;
              if (!actions.isViewingScope(snapProjectId, snapVolumeId)) return;

              const prevCatalogSig = actions.voiceDialogCatalogSignature(state.voicesData);
              state.voicesData = freshVoices;
              if (freshVoices.tts_install && typeof freshVoices.tts_install === "object") {
                actions.ingestTtsInstallPayload(freshVoices.tts_install, {
                  fallbackEngine: freshVoices.engine || "",
                  fromVoicesEpoch: snapInstallEpoch,
                  fromLocaleRefresh: true,
                });
              }
              actions.renderVoicesList(freshVoices);
              if (els.voiceDialog && els.voiceDialog.open && state.pendingVoiceRole) {
                const roleKey = state.pendingVoiceRole.role;
                const refreshedRole = Array.isArray(freshVoices.roles)
                  ? freshVoices.roles.find((r) => r && r.role === roleKey)
                  : null;
                if (refreshedRole) state.pendingVoiceRole = refreshedRole;
                rerenderOpenVoiceDialogLocalized(freshVoices, { prevCatalogSig });
              }
            })
            .catch(() => {}),
        );
      }
    }

    if (actions.isSettingsPageVisible()) {
      const snapSettingsProjectId = state.settingsProjectId;
      const settingsQuery = snapSettingsProjectId ? `?project_id=${encodeURIComponent(snapSettingsProjectId)}` : "";
      for (const engKey of TTS_INSTALL_ENGINES) {
        coveredInstallEngines.add(engKey);
      }
      tasks.push(
        actions.apiRequest(`/api/settings${settingsQuery}`, reqOpts)
          .then((freshSettings) => {
            if (isStale() || !freshSettings) return;
            if (!actions.isSettingsPageVisible()) return;
            if (state.settingsProjectId !== snapSettingsProjectId) return;
            applyLocalizedSettingsRefresh(freshSettings, snapInstallEpoch);
          })
          .catch(() => {}),
      );
    }

    if (state.ttsInstallEndpointSupported && !state.ttsInstallEndpointUnavailable) {
      const candidateEngines = new Set();
      const activeEngine = actions.resolveActiveVoiceEngine(state.voicesData);
      if (activeEngine && state.ttsInstallByEngine[activeEngine] && !coveredInstallEngines.has(activeEngine)) {
        candidateEngines.add(activeEngine);
      }
      for (const eng of candidateEngines) {
        if (state.ttsInstallSubmitting[eng]) continue;
        const engSeq = Number(state.ttsInstallSeq[eng]) || 0;
        tasks.push(
          actions.apiRequestWithStatus(`/api/tts/install?engine=${encodeURIComponent(eng)}`, reqOpts)
            .then(({ payload }) => {
              if (isStale() || !payload) return;
              if (state.ttsInstallMutationEpoch !== snapInstallEpoch) return;
              if ((Number(state.ttsInstallSeq[eng]) || 0) !== engSeq) return;
              if (state.ttsInstallSubmitting[eng]) return;
              actions.ingestTtsInstallPayload(payload, {
                fallbackEngine: eng,
                fromVoicesEpoch: snapInstallEpoch,
                fromLocaleRefresh: true,
              });
            })
            .catch(() => {}),
        );
      }
    }

    return Promise.all(tasks);
  }

  function refreshLocalizedAuxiliaryUi() {
    const reqSeq = ++state.localeRefreshSeq;
    const snapLocaleEpoch = state.localeEpoch;
    const requestedLocale = getCurrentUiLocale();
    const isStale = () => (
      state.disposed ||
      reqSeq !== state.localeRefreshSeq ||
      state.localeEpoch !== snapLocaleEpoch ||
      getCurrentUiLocale() !== requestedLocale
    );

    if (state.status) {
      actions.renderGlobalReadiness();
    }
    actions.renderProjectList();
    if (state.projectDetail) {
      const detail = state.projectDetail;
      const activeChapter = actions.getSelectedChapter(detail);
      actions.renderVolumeAndChapters(detail);
      actions.renderRunsPicker(state.runsData);
      actions.renderReaderHeader(detail, activeChapter, { liveProgress: false });
      actions.renderOutputPane(detail);
      if (state.voicesData) {
        actions.renderVoicesList(state.voicesData);
      }
    } else if (state.status) {
      actions.renderReaderHeader(null, null);
      actions.renderOutputPane(null);
      const reader = core.readerApi();
      if (reader && typeof reader.renderEmptyLibrary === "function") {
        reader.renderEmptyLibrary((state.status && state.status.max_upload_mb) || 100);
      }
    }

    if (els.consentDialog && els.consentDialog.open && state.pendingConsent) {
      actions.renderConsentDialogContent(state.pendingConsent);
    }
    if (els.uncertainDialog && els.uncertainDialog.open && state.pendingUncertain) {
      actions.renderUncertainDialogContent(state.pendingUncertain);
    }
    if (els.rerunConfirmDialog && els.rerunConfirmDialog.open && state.pendingRerunConfirm) {
      actions.renderRerunConfirmDialogContent(state.pendingRerunConfirm);
    }
    if (els.voiceDialog && els.voiceDialog.open && state.pendingVoiceRole) {
      rerenderOpenVoiceDialogLocalized(state.voicesData);
    }
    if (els.singleVoiceDialog && els.singleVoiceDialog.open && state.pendingSingleVoice) {
      actions.renderSingleVoiceDialogContent(state.pendingSingleVoice);
    }
    if (actions.isSettingsPageVisible()) {
      rerenderOpenSettingsPageLocalized();
    }
    if (els.omniAddVoiceDialog && els.omniAddVoiceDialog.open) {
      actions.rerenderOpenOmniAddVoiceDialogLocalized();
    }
    if (els.omniDeleteVoiceDialog && els.omniDeleteVoiceDialog.open) {
      actions.rerenderOpenOmniDeleteVoiceDialogLocalized();
    }
    if (els.m4bExportDialog && els.m4bExportDialog.open) {
      actions.rerenderOpenM4bExportDialogLocalized();
    }
    if (els.projectImportDialog && els.projectImportDialog.open && typeof actions.rerenderOpenProjectImportDialogLocalized === "function") {
      actions.rerenderOpenProjectImportDialogLocalized();
    }
    const batch = core.batchApi();
    if (batch && typeof batch.rerenderLocalized === "function") {
      batch.rerenderLocalized();
    }

    actions.renderAllTtsInstallSurfaces();

    return refreshLocalizedBackendReadOnly(reqSeq, requestedLocale, isStale);
  }

  function handleLocaleChange(event) {
    if (state.disposed) return;
    state.localeEpoch += 1;
    state.pollSeq += 1;
    actions.syncViewAccessibilityMeta();
    if (!state.pendingProjectId && !state.scopeTransitioning) {
      state.loadRequestSeq += 1;
      state.voicesSeq += 1;
    }
    notify();

    actions.syncProjectContextMenuState();
    refreshOpenProjectDialogsForLocale();
    if (!state.projectDetail) {
      actions.renderVolumeAndChapters(null);
      actions.renderRunsPicker(null);
      if (!state.status) {
        actions.renderReaderHeader(null, null);
        actions.renderOutputPane(null);
      }
    }

    if (!event) {
      refreshModuleLocales();
    }

    try {
      const auxResult = refreshLocalizedAuxiliaryUi();
      if (auxResult && typeof auxResult.catch === "function") {
        auxResult.catch(() => {});
      }
    } catch (_err) {
      // Keep Studio locale switch resilient if auxiliary refresh throws.
    }
  }

  return {
    getCurrentUiLocale,
    refreshOpenProjectDialogsForLocale,
    refreshModuleLocales,
    rerenderOpenVoiceDialogLocalized,
    rerenderOpenSettingsPageLocalized,
    applyLocalizedSettingsRefresh,
    refreshLocalizedBackendReadOnly,
    refreshLocalizedAuxiliaryUi,
    handleLocaleChange,
  };
}
