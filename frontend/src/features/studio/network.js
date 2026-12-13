import { MAX_LOCALE_READ_REISSUES, PROJECT_VOLUME_STORAGE_PREFIX } from "./constants.js";

export function createNetworkModule(ctx) {
  const { services, state, els, actions, core, lifecycle } = ctx;

  function readCsrfToken() {
    if (services && typeof services.csrfToken === "string") {
      return services.csrfToken;
    }
    const doc = core.getDoc();
    if (!doc || typeof doc.querySelector !== "function") return "";
    const csrfMeta = doc.querySelector('meta[name="csrf-token"]');
    return csrfMeta ? csrfMeta.getAttribute("content") || "" : "";
  }

  function getFetchImpl() {
    if (services && typeof services.fetch === "function") {
      return services.fetch;
    }
    const win = core.getWin();
    if (win && typeof win.fetch === "function") {
      return win.fetch.bind(win);
    }
    if (typeof fetch === "function") {
      return fetch;
    }
    throw new Error("Fetch API is not available.");
  }

  function parseProjectIdFromApiUrl(url) {
    const raw = String(url || "");
    const match = raw.match(/^\/api\/projects\/([^/?#]+)/);
    if (!match) return null;
    try {
      return decodeURIComponent(match[1]);
    } catch (_err) {
      return match[1];
    }
  }

  function parseQueryParamFromUrl(url, key) {
    const raw = String(url || "");
    const qIdx = raw.indexOf("?");
    if (qIdx < 0) return null;
    const query = raw.slice(qIdx + 1).split("#")[0];
    for (const pair of query.split("&")) {
      if (!pair) continue;
      const eqIdx = pair.indexOf("=");
      const k = eqIdx >= 0 ? pair.slice(0, eqIdx) : pair;
      if (k !== key) continue;
      const v = eqIdx >= 0 ? pair.slice(eqIdx + 1) : "";
      try {
        return decodeURIComponent(v);
      } catch (_err) {
        return v;
      }
    }
    return null;
  }

  function createAbortError() {
    if (typeof DOMException === "function") {
      try {
        return new DOMException("Aborted", "AbortError");
      } catch (_err) {
        // Fallback below.
      }
    }
    const err = new Error("Aborted");
    err.name = "AbortError";
    return err;
  }

  function shouldReissueStaleLocaleRead(url, scopeSnap, options) {
    if (state.disposed) return false;
    if (options && options.signal && options.signal.aborted) {
      return false;
    }
    const raw = String(url || "");
    const pathOnly = raw.split("?")[0];

    if (/^\/api\/projects\/[^/]+\/job$/.test(pathOnly) && state.pollSeq !== scopeSnap.pollSeq) {
      return false;
    }

    const urlProjectId = parseProjectIdFromApiUrl(raw);
    if (urlProjectId !== null) {
      const liveProjectId = state.pendingProjectId || state.selectedProjectId || (state.projectDetail && state.projectDetail.id) || null;
      if (liveProjectId && liveProjectId !== urlProjectId) {
        return false;
      }
      if (/^\/api\/projects\/[^/]+\/voices$/.test(pathOnly) && state.voicesSeq !== scopeSnap.voicesSeq) {
        return false;
      }
      if (/^\/api\/projects\/[^/]+(?:\/runs)?$/.test(pathOnly) && state.loadRequestSeq !== scopeSnap.loadRequestSeq) {
        return false;
      }
      const urlVolParam = parseQueryParamFromUrl(raw, "volume_id");
      if (urlVolParam !== null && state.selectedVolumeId !== scopeSnap.selectedVolumeId) {
        return false;
      }
      return true;
    }

    if (pathOnly === "/api/settings") {
      const urlPid = parseQueryParamFromUrl(raw, "project_id");
      if (urlPid !== null && state.selectedProjectId !== scopeSnap.selectedProjectId) {
        return false;
      }
      return true;
    }

    return true;
  }

  function createLinkedAbortController(externalSignal) {
    if (typeof AbortController !== "function") {
      return {
        signal: externalSignal,
        cleanup: () => {},
      };
    }
    const controller = new AbortController();
    const unregister = lifecycle.trackAbortController(controller);

    let onExternalAbort = null;
    if (externalSignal) {
      if (externalSignal.aborted) {
        controller.abort();
      } else if (typeof externalSignal.addEventListener === "function") {
        onExternalAbort = () => controller.abort();
        externalSignal.addEventListener("abort", onExternalAbort, { once: true });
      }
    }

    return {
      signal: controller.signal,
      cleanup: () => {
        unregister();
        if (externalSignal && onExternalAbort && typeof externalSignal.removeEventListener === "function") {
          externalSignal.removeEventListener("abort", onExternalAbort);
        }
      },
    };
  }

  async function apiRequestWithStatus(url, options = {}) {
    if (state.disposed) {
      throw createAbortError();
    }
    const method = (options.method || "GET").toUpperCase();
    const isReadOnly = method === "GET" || method === "HEAD";
    const rawHeaders = options.headers || {};
    const hasExplicitLocale = Object.keys(rawHeaders).some((k) => k.toLowerCase() === "x-studio-locale");
    const allowLocaleReissue = isReadOnly && !hasExplicitLocale;
    const scopeSnap = {
      selectedProjectId: state.selectedProjectId,
      selectedVolumeId: state.selectedVolumeId,
      loadRequestSeq: state.loadRequestSeq,
      voicesSeq: state.voicesSeq,
      pollSeq: state.pollSeq,
    };

    const fetchFn = getFetchImpl();
    const maxAttempts = allowLocaleReissue ? MAX_LOCALE_READ_REISSUES : 0;

    for (let attempt = 0; attempt <= maxAttempts; attempt += 1) {
      if (state.disposed || (options.signal && options.signal.aborted)) {
        throw createAbortError();
      }
      const requestLocale = core.uiLocale();
      const headers = hasExplicitLocale
        ? Object.assign({}, rawHeaders)
        : Object.assign({}, rawHeaders, { "X-Studio-Locale": requestLocale });
      if (!isReadOnly) {
        headers["X-CSRF-Token"] = readCsrfToken();
      }

      const linked = createLinkedAbortController(options.signal);
      let response;
      try {
        response = await fetchFn(url, {
          method,
          headers,
          body: options.body,
          signal: linked.signal,
          credentials: "same-origin",
        });
      } finally {
        linked.cleanup();
      }

      if (state.disposed) {
        throw createAbortError();
      }

      if (allowLocaleReissue && core.uiLocale() !== requestLocale && attempt < maxAttempts) {
        if (options.signal && options.signal.aborted) {
          throw createAbortError();
        }
        if (shouldReissueStaleLocaleRead(url, scopeSnap, options)) {
          if (response && response.body && typeof response.body.cancel === "function") {
            response.body.cancel().catch(() => {});
          }
          continue;
        }
      }
      let payload = null;
      try {
        payload = await response.json();
      } catch (_err) {
        payload = null;
      }
      if (state.disposed) {
        throw createAbortError();
      }
      if (allowLocaleReissue && core.uiLocale() !== requestLocale && attempt < maxAttempts) {
        if (options.signal && options.signal.aborted) {
          throw createAbortError();
        }
        if (shouldReissueStaleLocaleRead(url, scopeSnap, options)) {
          continue;
        }
      }
      if (!response.ok) {
        const error = new Error(
          (payload && (payload.error || payload.message)) ||
          core.t("Yêu cầu thất bại (HTTP {status}).", { status: response.status }),
        );
        error.status = response.status;
        error.code = (payload && payload.code) || "http_error";
        error.details = (payload && payload.details) || {};
        error.payload = payload;
        throw error;
      }
      return { status: response.status, payload };
    }
    return { status: 0, payload: null };
  }

  async function apiRequest(url, options = {}) {
    const { payload } = await apiRequestWithStatus(url, options);
    return payload;
  }

  function rememberProject(projectId) {
    const win = core.getWin();
    try {
      if (!win || !win.localStorage) return;
      if (projectId) {
        win.localStorage.setItem("story_audiobook_last_project", projectId);
      } else if (typeof win.localStorage.removeItem === "function") {
        win.localStorage.removeItem("story_audiobook_last_project");
      }
    } catch (_err) {
      // Ignore storage errors.
    }
  }

  function projectVolumeStorageKey(projectId) {
    return `${PROJECT_VOLUME_STORAGE_PREFIX}${projectId}`;
  }

  function loadRememberedVolume(projectId) {
    if (!projectId) return undefined;
    const win = core.getWin();
    try {
      if (!win || !win.localStorage) return undefined;
      const raw = win.localStorage.getItem(projectVolumeStorageKey(projectId));
      if (raw === null || raw === undefined) return undefined;
      const validId = actions.parsePositiveVolumeId(raw);
      if (validId !== null) return validId;
      forgetProjectVolume(projectId);
    } catch (_err) {
      // Ignore storage errors.
    }
    return undefined;
  }

  function rememberProjectVolume(projectId, volumeId) {
    if (!projectId) return;
    const validId = actions.parsePositiveVolumeId(volumeId);
    if (validId === null) return;
    const win = core.getWin();
    try {
      if (!win || !win.localStorage) return;
      win.localStorage.setItem(
        projectVolumeStorageKey(projectId),
        String(validId),
      );
    } catch (_err) {
      // Ignore storage errors.
    }
  }

  function forgetProjectVolume(projectId) {
    if (!projectId) return;
    const key = projectVolumeStorageKey(projectId);
    const win = core.getWin();
    try {
      if (!win || !win.localStorage) return;
      if (typeof win.localStorage.removeItem === "function") {
        win.localStorage.removeItem(key);
      } else if (typeof win.localStorage.setItem === "function") {
        win.localStorage.setItem(key, "");
      }
    } catch (_err) {
      // Ignore storage errors.
    }
  }

  function normalizeVolumeKey(volumeId) {
    return volumeId === null || volumeId === undefined ? "all" : String(volumeId);
  }

  function isSingleVolumeProject(detail) {
    const volumes = detail && Array.isArray(detail.volumes) ? detail.volumes : [];
    return volumes.length <= 1;
  }

  function isMultiVolumeProject(detail, voicesData = null) {
    if (detail && Array.isArray(detail.volumes)) {
      return detail.volumes.length > 1;
    }
    if (voicesData && typeof voicesData.is_multi_volume === "boolean") {
      return voicesData.is_multi_volume;
    }
    return false;
  }

  function resolveJobVolume(detail, job) {
    if (!job) return null;
    if (Number.isInteger(job.chapter_id)) {
      const chapters = Array.isArray(detail && detail.chapters) ? detail.chapters : [];
      const match = chapters.find((c) => c && c.id === job.chapter_id);
      if (match && Number.isInteger(match.volume_id)) return match.volume_id;
    }
    return job.volume_id === undefined ? null : job.volume_id;
  }

  function jobMatchesDetailExactScope(detail, job = null) {
    const j = job || (detail && detail.job) || null;
    if (!detail || !j) return false;
    if (
      Number.isInteger(j.run_number) &&
      Number.isInteger(detail.active_run_number) &&
      j.run_number !== detail.active_run_number
    ) {
      return false;
    }
    if (Number.isInteger(j.chapter_id)) return false;
    if (isSingleVolumeProject(detail)) return true;
    const detailVol = detail.selected_volume_id === undefined ? null : detail.selected_volume_id;
    const jobVol = j.volume_id === undefined ? null : j.volume_id;
    return detailVol === jobVol;
  }

  function jobAppliesToDetailScope(detail, job = null) {
    const j = job || (detail && detail.job) || null;
    if (!detail || !j) return false;
    if (
      Number.isInteger(j.run_number) &&
      Number.isInteger(detail.active_run_number) &&
      j.run_number !== detail.active_run_number
    ) {
      return false;
    }
    if (isSingleVolumeProject(detail)) return true;
    const detailVol = detail.selected_volume_id === undefined ? null : detail.selected_volume_id;
    if (detailVol === null) return true;
    if (Number.isInteger(j.chapter_id)) {
      const chapters = Array.isArray(detail.chapters) ? detail.chapters : [];
      if (chapters.length > 0) {
        return chapters.some((c) => c && c.id === j.chapter_id);
      }
    }
    const jobVol = resolveJobVolume(detail, j);
    return jobVol === null || detailVol === jobVol;
  }

  function rememberBoundedMap(map, key, value, maxSize = 32) {
    if (map.size >= maxSize && !map.has(key)) {
      const oldest = map.keys().next().value;
      if (oldest !== undefined) map.delete(oldest);
    }
    map.set(key, value);
  }

  function rememberBoundedSet(set, key, maxSize = 32) {
    if (set.size >= maxSize && !set.has(key)) {
      const oldest = set.values().next().value;
      if (oldest !== undefined) set.delete(oldest);
    }
    set.add(key);
  }

  function buildOwnedPrimaryRunKey(projectId, runNumber, volumeId, jobId) {
    const cleanPid = typeof projectId === "string" ? projectId.trim() : "";
    const cleanJobId = typeof jobId === "string" ? jobId.trim() : "";
    if (!cleanPid || !cleanJobId) return null;
    const runPart = Number.isInteger(runNumber) && runNumber > 0 ? String(runNumber) : "";
    return `${cleanPid}|${runPart}|${normalizeVolumeKey(volumeId)}|${cleanJobId}`;
  }

  function extractDetailOwnedRunKey(detail) {
    if (!detail || !detail.id || !detail.job) return null;
    const job = detail.job;
    const jobId = (typeof job.job_id === "string" && job.job_id.trim())
      || (typeof detail.job_id === "string" && detail.job_id.trim())
      || "";
    if (!jobId) return null;
    const detailVol = detail.selected_volume_id === undefined ? null : detail.selected_volume_id;
    const jobVol = job.volume_id === undefined ? null : job.volume_id;
    if (detailVol !== jobVol) return null;
    const runNum = Number.isInteger(job.run_number)
      ? job.run_number
      : (Number.isInteger(detail.active_run_number) ? detail.active_run_number : null);
    return buildOwnedPrimaryRunKey(detail.id, runNum, detailVol, jobId);
  }

  function hasTerminalPipelineSuccess(detail, ownedEntry) {
    if (!detail || !detail.job) return false;
    if (detail.job.active === true || detail.job.status !== "completed") return false;
    if (Array.isArray(detail.phases) && detail.phases.length > 0) {
      if (ownedEntry && ownedEntry.mode === "single" && ownedEntry.phase) {
        const targetPhase = detail.phases.find((p) => p && p.id === ownedEntry.phase);
        if (targetPhase && targetPhase.state === "done") return true;
      }
      const mergePhase = detail.phases.find((p) => p && p.id === "merge_export");
      if (mergePhase && mergePhase.state === "done") return true;
      if (detail.phases.length >= 5 && detail.phases.every((p) => p && p.state === "done")) return true;
    }
    if (detail.action === "finished" && detail.stats) {
      const included = Number(detail.stats.included_chapters || 0);
      const current = Number(detail.stats.current_audio_chapters || 0);
      return included > 0 && current >= included;
    }
    return false;
  }

  function trackOwnedPrimaryRun(payload, { projectId, volumeId, runNumber, mode, phase }) {
    if (!payload) return null;
    const job = payload.job || {};
    const jobId = (typeof payload.job_id === "string" && payload.job_id.trim())
      || (typeof job.job_id === "string" && job.job_id.trim())
      || "";
    if (!jobId) return null;
    const effectivePid = payload.id || projectId;
    const effectiveVol = job.volume_id !== undefined
      ? job.volume_id
      : (payload.selected_volume_id !== undefined ? payload.selected_volume_id : volumeId);
    const effectiveRun = Number.isInteger(job.run_number)
      ? job.run_number
      : (Number.isInteger(payload.active_run_number) ? payload.active_run_number : runNumber);
    const key = buildOwnedPrimaryRunKey(effectivePid, effectiveRun, effectiveVol, jobId);
    if (!key || state.completedPrimaryRuns.has(key)) return key;
    rememberBoundedMap(state.ownedPrimaryRuns, key, {
      key,
      projectId: effectivePid,
      runNumber: effectiveRun,
      volumeId: effectiveVol === undefined ? null : effectiveVol,
      jobId,
      mode: mode === "single" || mode === "from_phase" || mode === "rerun_all" ? mode : "continue",
      phase: phase || null,
    });
    return key;
  }

  function maybeCompleteOwnedPrimaryRun(detail, { live = false } = {}) {
    const key = extractDetailOwnedRunKey(detail);
    if (!key) return false;
    const owned = state.ownedPrimaryRuns.get(key);
    if (!owned) return false;
    const job = detail.job || {};
    if (job.active === true) {
      return false;
    }
    state.ownedPrimaryRuns.delete(key);
    if (!live || state.completedPrimaryRuns.has(key)) {
      return false;
    }
    if (!hasTerminalPipelineSuccess(detail, owned)) {
      return false;
    }
    rememberBoundedSet(state.completedPrimaryRuns, key);
    if (
      isViewingScope(detail.id, detail.selected_volume_id) &&
      els.primaryActionBtn &&
      typeof els.primaryActionBtn.done === "function"
    ) {
      els.primaryActionBtn.done();
      return true;
    }
    return false;
  }

  function isViewingScope(projectId, volumeId) {
    if (!state.projectDetail || state.selectedProjectId !== projectId) return false;
    if (volumeId === undefined) return true;
    const activeVol = state.selectedVolumeId !== undefined ? state.selectedVolumeId : state.projectDetail.selected_volume_id;
    return activeVol === volumeId;
  }

  return {
    parseProjectIdFromApiUrl,
    parseQueryParamFromUrl,
    createAbortError,
    shouldReissueStaleLocaleRead,
    apiRequestWithStatus,
    apiRequest,
    rememberProject,
    projectVolumeStorageKey,
    loadRememberedVolume,
    rememberProjectVolume,
    forgetProjectVolume,
    normalizeVolumeKey,
    isSingleVolumeProject,
    isMultiVolumeProject,
    resolveJobVolume,
    jobMatchesDetailExactScope,
    jobAppliesToDetailScope,
    rememberBoundedMap,
    rememberBoundedSet,
    buildOwnedPrimaryRunKey,
    extractDetailOwnedRunKey,
    hasTerminalPipelineSuccess,
    trackOwnedPrimaryRun,
    maybeCompleteOwnedPrimaryRun,
    isViewingScope,
  };
}
