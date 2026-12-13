import assert from "node:assert/strict";
import { withBrowserSession } from "./cdp_harness.mjs";
import { chooseAudioVersion, selectStudioPhase } from "./audio_version_helpers.mjs";

const cfg = JSON.parse(process.argv[2] || "{}");
if (!cfg.url || !cfg.chromeBin || !cfg.espeakModelDir || !cfg.pythonExe) {
  throw new Error("Missing url, chromeBin, espeakModelDir, or pythonExe in config");
}
const CANONICAL_LANGUAGES = Array.isArray(cfg.expectedCanonicalLanguages) && cfg.expectedCanonicalLanguages.length > 0
  ? cfg.expectedCanonicalLanguages
  : ["vi", "en", "zh", "ja", "ko", "fr", "de", "es", "it", "pt", "ru", "hi", "th", "id"];

async function selectPhaseTab(session, _index, value) {
  await selectStudioPhase(session, value);
}

async function verifyEditionMediaAndAudio(session, lang, expectedMergedBytes, expectedChapterBytes) {
  await session.waitFor(
    `(() => {
      const audio = document.getElementById("audio-player");
      const mergedLink = document.getElementById("download-merged-link");
      return Boolean(
        mergedLink && !mergedLink.hidden && (mergedLink.getAttribute("href") || "").includes("language=${lang}")
        && audio && (audio.getAttribute("src") || audio.currentSrc || "").includes("language=${lang}")
        && audio.readyState >= 1 && !audio.error
      );
    })()`,
    { timeoutMs: 10000, label: `Real ${lang} merged download and audio player load cleanly` },
  );
  const mediaCheck = await session.evalJs(`(async () => {
    const mergedLink = document.getElementById("download-merged-link");
    const chLink = document.getElementById("player-download-link");
    const audio = document.getElementById("audio-player");
    const fetchBytes = async (href) => {
      const resp = await fetch(href, { credentials: "same-origin" });
      const buf = await resp.arrayBuffer();
      return {
        status: resp.status,
        contentType: resp.headers.get("content-type") || "",
        contentDisposition: resp.headers.get("content-disposition") || "",
        byteLength: buf.byteLength,
      };
    };
    const mergedHref = mergedLink?.getAttribute("href") || "";
    const chHref = chLink?.getAttribute("href") || "";
    return {
      mergedHidden: Boolean(mergedLink?.hidden),
      mergedHref,
      mergedFetch: mergedHref ? await fetchBytes(mergedHref) : null,
      chHref,
      chFetch: chHref ? await fetchBytes(chHref) : null,
      audioSrc: audio?.getAttribute("src") || audio?.currentSrc || "",
      audioReadyState: Number(audio?.readyState || 0),
      audioError: audio?.error ? String(audio.error.code) : null,
    };
  })()`);
  assert.equal(mediaCheck.mergedHidden, false, `${lang} merged MP3 download must stay visible`);
  assert.ok(mediaCheck.mergedHref.includes(`language=${lang}`) && mediaCheck.mergedHref.includes("download=1"), `Expected ${lang} merged download URL, got: ${mediaCheck.mergedHref}`);
  assert.equal(mediaCheck.mergedFetch?.status, 200, `${lang} merged MP3 download must return HTTP 200`);
  assert.ok(mediaCheck.mergedFetch?.contentDisposition.toLowerCase().includes("attachment"), `${lang} merged MP3 must serve as attachment`);
  assert.ok(mediaCheck.mergedFetch?.contentType.toLowerCase().includes("audio/mpeg"), `${lang} merged MP3 must serve audio/mpeg`);
  if (expectedMergedBytes) {
    assert.equal(mediaCheck.mergedFetch?.byteLength, expectedMergedBytes, `${lang} merged MP3 byte length must match seeded export`);
  }
  assert.equal(mediaCheck.chFetch?.status, 200, `${lang} chapter MP3 download must return HTTP 200`);
  if (expectedChapterBytes) {
    assert.equal(mediaCheck.chFetch?.byteLength, expectedChapterBytes, `${lang} chapter MP3 byte length must match seeded chapter`);
  }
  assert.equal(mediaCheck.audioError, null, `Audio player must load real ${lang} MP3 without error`);
  assert.ok(mediaCheck.audioReadyState >= 1, `Expected loaded ${lang} audio metadata, got readyState=${mediaCheck.audioReadyState}`);
}

async function main() {
  await withBrowserSession(
    {
      chromeBin: cfg.chromeBin,
      viewport: { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false },
      reducedMotion: true,
      sessionLabel: "espeak-settings-e2e",
    },
    async (session) => {
      // 1) Open Settings -> TTS tab directly and wait for settings hydration
      await session.navigate(`${cfg.url}/#settings/tts`);
      await session.waitFor(
        `!document.getElementById("settings-page")?.hidden
          && !document.getElementById("settings-panel-tts")?.hidden
          && !document.getElementById("settings-save-btn")?.disabled
          && Boolean(document.getElementById("settings-tts-engine"))`,
        { timeoutMs: 12000, label: "Settings TTS panel opens and hydrates" },
      );

      // 2) Verify #settings-tts-engine contains the eSpeak NG option and select it
      const engineOptions = await session.evalJs(`Array.from(document.querySelectorAll('#settings-tts-engine option')).map(o => ({ value: o.value, text: o.textContent.trim() }))`);
      const espeakOpt = engineOptions.find((o) => o.value === "espeak");
      assert.ok(espeakOpt, `Expected <option value="espeak"> in #settings-tts-engine, got ${JSON.stringify(engineOptions)}`);
      assert.ok(espeakOpt.text.includes("eSpeak NG"), `Expected eSpeak NG label, got ${espeakOpt.text}`);

      await session.evalJs(`(() => {
        const sel = document.getElementById("settings-tts-engine");
        sel.value = "espeak";
        sel.dispatchEvent(new Event("change", { bubbles: true }));
      })()`);

      await session.waitFor(
        `document.getElementById("settings-tts-engine")?.value === "espeak" && (document.getElementById("settings-tts-guidance")?.textContent || "").includes("CPU")`,
        { timeoutMs: 8000, label: "Selecting espeak updates CPU guidance" },
      );

      const viEspeakState = await session.evalJs(`(() => {
        const dev = document.getElementById("settings-tts-device");
        const hfRow = document.getElementById("settings-tts-hf-cache-row");
        const guidance = document.getElementById("settings-tts-guidance")?.textContent.trim() || "";
        const installCard = document.querySelector("#settings-tts-install .tts-install-card");
        return {
          deviceValue: dev?.value || "",
          deviceDisabled: Boolean(dev?.disabled),
          hfRowHidden: Boolean(hfRow?.hidden),
          guidance,
          installVisible: !document.getElementById("settings-tts-install")?.hidden,
          installEngine: installCard?.dataset?.engine || "",
          installState: installCard?.dataset?.installState || "",
        };
      })()`);
      assert.equal(viEspeakState.deviceValue, "cpu", "eSpeak NG must lock device to CPU");
      assert.equal(viEspeakState.deviceDisabled, true, "eSpeak NG device selector must be disabled (CPU-only)");
      assert.equal(viEspeakState.hfRowHidden, true, "eSpeak NG must hide VieNeu HF cache row");
      assert.ok(viEspeakState.guidance.includes("eSpeak NG") && viEspeakState.guidance.includes("CPU"), `Expected VI CPU guidance, got: ${viEspeakState.guidance}`);
      assert.equal(viEspeakState.installVisible, true, "Uninstalled eSpeak NG must surface install/status card");
      assert.equal(viEspeakState.installEngine, "espeak", `Install card must bind engine=espeak, got ${viEspeakState.installEngine}`);

      // 2b) Verify Supertonic 3 (CPU English-only) option, CPU device lock, and OpenRAIL (e) disclosure link in Settings
      const supertonicCheck = await session.evalJs(`(() => {
        const sel = document.getElementById("settings-tts-engine");
        const hasOpt = Boolean(sel && sel.querySelector('option[value="supertonic"]'));
        if (!hasOpt) return { hasOpt: false };
        sel.value = "supertonic";
        sel.dispatchEvent(new Event("change", { bubbles: true }));
        const dev = document.getElementById("settings-tts-device");
        const hfRow = document.getElementById("settings-tts-hf-cache-row");
        const licNote = document.getElementById("settings-tts-license-note");
        const licLink = document.getElementById("settings-tts-license-link");
        const out = {
          hasOpt: true,
          deviceValue: dev?.value || "",
          deviceDisabled: Boolean(dev?.disabled),
          hfRowHidden: Boolean(hfRow?.hidden),
          licNoteHidden: Boolean(licNote?.hidden),
          licHref: licLink?.getAttribute("href") || "",
        };
        sel.value = "espeak";
        sel.dispatchEvent(new Event("change", { bubbles: true }));
        return out;
      })()`);
      assert.equal(supertonicCheck.hasOpt, true, "Settings TTS selector must include Supertonic 3 option");
      assert.equal(supertonicCheck.deviceValue, "cpu", "Supertonic 3 must lock device to CPU");
      assert.equal(supertonicCheck.deviceDisabled, true, "Supertonic 3 device selector must be disabled");
      assert.equal(supertonicCheck.hfRowHidden, true, "Supertonic 3 must hide VieNeu HF cache row");
      assert.equal(supertonicCheck.licNoteHidden, false, "Supertonic 3 must display OpenRAIL (e) disclosure note in Settings");
      assert.ok(supertonicCheck.licHref.includes("Supertone/supertonic-3"), `Expected official Supertonic 3 OpenRAIL link, got: ${supertonicCheck.licHref}`);

      // 3) Live EN locale switch translates option + CPU guidance cleanly without Vietnamese diacritics
      await session.evalJs(`window.StudioI18n.setLocale("en", { persist: false })`);
      await session.waitFor(
        `(() => { const g = document.getElementById("settings-tts-guidance")?.textContent || ""; return g.includes("eSpeak NG") && /CPU/i.test(g) && !/[àáảãạăắằẳẵặâấầẩẫậđèéẻẽẹêếềểễệìíỉĩịòóỏõọôốồổỗộơớờởỡợùúủũụưứừửữựỳýỷỹỵ]/i.test(g); })()`,
        { timeoutMs: 6000, label: "EN locale updates espeak CPU guidance" },
      );
      const enGuidance = await session.evalJs(`({
        guidance: document.getElementById("settings-tts-guidance")?.textContent.trim() || "",
        optionText: document.querySelector('#settings-tts-engine option[value="espeak"]')?.textContent.trim() || "",
      })`);
      const viDiacriticsRe = /[àáảãạăắằẳẵặâấầẩẫậđèéẻẽẹêếềểễệìíỉĩịòóỏõọôốồổỗộơớờởỡợùúủũụưứừửữựỳýỷỹỵ]/i;
      assert.ok(enGuidance.guidance.includes("eSpeak NG") && /CPU/i.test(enGuidance.guidance), `Unexpected EN guidance: ${enGuidance.guidance}`);
      assert.ok(!viDiacriticsRe.test(enGuidance.guidance), `Leftover VI diacritics in EN guidance: ${enGuidance.guidance}`);
      assert.ok(enGuidance.optionText.includes("eSpeak NG") && /CPU/i.test(enGuidance.optionText), `Expected localized EN option text, got ${enGuidance.optionText}`);
      assert.ok(!viDiacriticsRe.test(enGuidance.optionText), `Leftover VI diacritics in EN option text: ${enGuidance.optionText}`);

      // Switch back to VI before saving & continuing Studio checks
      await session.evalJs(`window.StudioI18n.setLocale("vi", { persist: false })`);
      await session.waitFor(
        `(() => { const g = document.getElementById("settings-tts-guidance")?.textContent || ""; return g.includes("eSpeak NG") && /CPU/i.test(g) && /[àáảãạăắằẳẵặâấầẩẫậđèéẻẽẹêếềểễệìíỉĩịòóỏõọôốồổỗộơớờởỡợùúủũụưứừửữựỳýỷỹỵ]/i.test(g); })()`,
        { timeoutMs: 6000, label: "VI locale restored for espeak guidance" },
      );

      // 4) Enter synthetic local eSpeak NG bundle path, save settings, reload, and verify voice catalog match
      await session.evalJs(`(() => {
        const adv = document.getElementById("settings-tts-advanced");
        if (adv) adv.open = true;
        const setVal = (id, val) => {
          const el = document.getElementById(id);
          el.value = val;
          el.dispatchEvent(new Event("input", { bubbles: true }));
          el.dispatchEvent(new Event("change", { bubbles: true }));
        };
        setVal("settings-tts-python", ${JSON.stringify(cfg.pythonExe)});
        setVal("settings-tts-model", ${JSON.stringify(cfg.espeakModelDir)});
        document.getElementById("settings-save-btn").click();
      })()`);

      await session.waitFor(
        `!document.getElementById("settings-save-btn")?.disabled && (document.getElementById("settings-save-status")?.textContent || "").trim().length > 0`,
        { timeoutMs: 10000, label: "Settings save finishes with status message" },
      );
      const saveStatusText = await session.evalJs(`document.getElementById("settings-save-status")?.textContent.trim() || ""`);
      assert.ok(saveStatusText.includes("Đã lưu cài đặt"), `Expected saved confirmation, got: ${saveStatusText}`);

      // Reload #settings/tts to verify persistence and real GET /api/tts/voices?engine=espeak catalog listing
      await session.reload();
      await session.waitFor(
        `!document.getElementById("settings-page")?.hidden
          && document.getElementById("settings-tts-engine")?.value === "espeak"
          && document.querySelectorAll("#settings-voice-library-list .settings-voice-item").length >= 2`,
        { timeoutMs: 12000, label: "Reloaded Settings restores espeak engine and lists real discovered espeak voices" },
      );

      const persistedEspeak = await session.evalJs(`(() => {
        const items = Array.from(document.querySelectorAll("#settings-voice-library-list .settings-voice-item")).map((el) => ({
          id: el.dataset.voiceId || "",
          name: el.querySelector(".settings-voice-item-name")?.textContent.trim() || "",
          lang: el.querySelector(".settings-voice-item-lang")?.textContent.trim() || "",
        }));
        return {
          engine: document.getElementById("settings-tts-engine")?.value || "",
          device: document.getElementById("settings-tts-device")?.value || "",
          deviceDisabled: Boolean(document.getElementById("settings-tts-device")?.disabled),
          model: document.getElementById("settings-tts-model")?.value || "",
          voices: items,
        };
      })()`);
      assert.equal(persistedEspeak.engine, "espeak");
      assert.equal(persistedEspeak.device, "cpu");
      assert.equal(persistedEspeak.deviceDisabled, true);
      assert.equal(persistedEspeak.model, cfg.espeakModelDir);
      assert.ok(persistedEspeak.voices.some((v) => v.lang.toLowerCase().startsWith("en")), `Expected en-US voice in espeak catalog: ${JSON.stringify(persistedEspeak.voices)}`);
      assert.ok(persistedEspeak.voices.some((v) => v.lang.toLowerCase().startsWith("zh")), `Expected Mandarin (zh) voice in espeak catalog: ${JSON.stringify(persistedEspeak.voices)}`);
      assert.ok(persistedEspeak.voices.some((v) => v.lang.toLowerCase().startsWith("ja")), `Expected Japanese (ja) voice in espeak catalog: ${JSON.stringify(persistedEspeak.voices)}`);
      assert.ok(persistedEspeak.voices.some((v) => v.lang.toLowerCase().startsWith("fr")), `Expected French (fr) voice in espeak catalog: ${JSON.stringify(persistedEspeak.voices)}`);

      // 5) Return to Studio on legacy-seeded project (persisted edition_purpose/usage_mode) and verify normal no-mode workflow
      await session.evalJs(`document.getElementById("setup-close-btn").click()`);
      await session.waitFor(
        `document.getElementById("settings-page")?.hidden && !document.getElementById("edition-bar")?.hidden`,
        { timeoutMs: 10000, label: "Returned to Studio workspace" },
      );
      await session.evalJs(`(() => {
        const tile = document.querySelector('#project-list [data-project-key="espeak-book"] .rail-project-tile');
        if (tile && !tile.classList.contains("is-active")) tile.click();
      })()`);
      await session.waitFor(
        `document.querySelector('#project-list [data-project-key="espeak-book"] .rail-project-tile.is-active') && (document.getElementById("project-title")?.textContent || "").includes("eSpeak Story")`,
        { timeoutMs: 10000, label: "Selected legacy English eSpeak Story project" },
      );

      const retiredUiOnOpen = await session.evalJs(`(() => {
        const langSel = document.getElementById("edition-language-select");
        return {
          langOptions: Array.from(langSel?.options || langSel?.querySelectorAll("option") || []).map((o) => o.value),
          currentLanguage: langSel?.value,
          addOptions: Array.from(document.getElementById("edition-add-language-select")?.options || []).map((o) => o.value),
          hasPurposeSelect: Boolean(document.getElementById("edition-purpose-select")),
          hasRightsPill: Boolean(document.getElementById("edition-rights-pill")),
          hasRightsNote: Boolean(document.getElementById("edition-rights-note")),
          rightsBadges: document.querySelectorAll(".pv-chip-rights-ok, .pv-chip-rights-warn").length,
        };
      })()`);
      assert.deepEqual(
        retiredUiOnOpen.addOptions,
        CANONICAL_LANGUAGES,
        "Add language must expose all supported output languages",
      );
      assert.ok(retiredUiOnOpen.langOptions.includes(retiredUiOnOpen.currentLanguage), "Saved audio versions include the current concrete edition");
      assert.equal(retiredUiOnOpen.hasPurposeSelect, false, "Retired purpose selector must not exist in Studio");
      assert.equal(retiredUiOnOpen.hasRightsPill, false, "Retired rights pill must not exist in Studio");
      assert.equal(retiredUiOnOpen.hasRightsNote, false, "Retired rights note must not exist in Studio");
      assert.equal(retiredUiOnOpen.rightsBadges, 0, "Retired rights badges must not render in Studio");

      // Switch edition language to 'en' (supported by espeak) and test compact per-edition engine override in sidebar Voices area
      await chooseAudioVersion(session, "en");
      await session.waitFor(
        `document.getElementById("edition-language-select")?.value === "en"
          && !document.getElementById("sidebar-edition-engine-row")?.hidden
          && !document.getElementById("download-merged-link")?.hidden
          && !document.getElementById("listening-dock")?.hidden`,
        { timeoutMs: 10000, label: "Switched edition to en with sidebar engine selector, merged download, and listening dock" },
      );

      const sidebarEngineBefore = await session.evalJs(`(() => {
        const row = document.getElementById("sidebar-edition-engine-row");
        const sel = document.getElementById("edition-tts-engine-select");
        return {
          inVoicesSection: Boolean(row && row.closest(".voices-section")),
          inEditionBar: Boolean(row && row.closest("#edition-bar")),
          value: sel?.value || "",
          options: Array.from(sel?.options || []).map((o) => o.value),
        };
      })()`);
      assert.equal(sidebarEngineBefore.inVoicesSection, true, "Per-edition engine override must live in sidebar .voices-section");
      assert.equal(sidebarEngineBefore.inEditionBar, false, "Per-edition engine override must NOT clutter top #edition-bar");
      assert.equal(sidebarEngineBefore.value, "auto", "Default per-edition engine must be Auto");
      assert.ok(sidebarEngineBefore.options.includes("espeak"), `Expected espeak in live en engine choices: ${JSON.stringify(sidebarEngineBefore.options)}`);

      // Pin en edition explicitly to espeak via live backend PATCH /edition
      await session.evalJs(`(() => {
        const sel = document.getElementById("edition-tts-engine-select");
        sel.value = "espeak";
        sel.dispatchEvent(new Event("change", { bubbles: true }));
      })()`);
      await session.waitFor(
        `document.getElementById("edition-tts-engine-select")?.value === "espeak" && !document.getElementById("edition-tts-engine-select")?.disabled`,
        { timeoutMs: 8000, label: "Real backend persists per-edition tts_engine override=espeak for en" },
      );

      // Verify real English merged MP3 download + chapter audio playback remain available in normal no-mode workflow
      await session.waitFor(
        `(() => {
          const audio = document.getElementById("audio-player");
          const mergedLink = document.getElementById("download-merged-link");
          return Boolean(
            mergedLink && !mergedLink.hidden && (mergedLink.getAttribute("href") || "").includes("language=en")
            && audio && (audio.getAttribute("src") || audio.currentSrc || "").includes("language=en")
            && audio.readyState >= 1 && !audio.error
          );
        })()`,
        { timeoutMs: 10000, label: "Real English merged download and audio player load cleanly" },
      );
      const enMediaCheck = await session.evalJs(`(async () => {
        const mergedLink = document.getElementById("download-merged-link");
        const chLink = document.getElementById("player-download-link");
        const audio = document.getElementById("audio-player");
        const fetchBytes = async (href) => {
          const resp = await fetch(href, { credentials: "same-origin" });
          const buf = await resp.arrayBuffer();
          return {
            status: resp.status,
            contentType: resp.headers.get("content-type") || "",
            contentDisposition: resp.headers.get("content-disposition") || "",
            byteLength: buf.byteLength,
          };
        };
        const mergedHref = mergedLink?.getAttribute("href") || "";
        const chHref = chLink?.getAttribute("href") || "";
        return {
          mergedHidden: Boolean(mergedLink?.hidden),
          mergedHref,
          mergedFetch: mergedHref ? await fetchBytes(mergedHref) : null,
          chHref,
          chFetch: chHref ? await fetchBytes(chHref) : null,
          audioSrc: audio?.getAttribute("src") || audio?.currentSrc || "",
          audioReadyState: Number(audio?.readyState || 0),
          audioError: audio?.error ? String(audio.error.code) : null,
          audioDuration: Number.isFinite(audio?.duration) ? Number(audio.duration) : 0,
        };
      })()`);
      assert.equal(enMediaCheck.mergedHidden, false, "English merged MP3 download must stay visible");
      assert.ok(enMediaCheck.mergedHref.includes("language=en") && enMediaCheck.mergedHref.includes("download=1"), `Expected en merged download URL, got: ${enMediaCheck.mergedHref}`);
      assert.equal(enMediaCheck.mergedFetch?.status, 200, "Merged MP3 download must return HTTP 200");
      assert.ok(enMediaCheck.mergedFetch?.contentDisposition.toLowerCase().includes("attachment"), "Merged MP3 must serve as attachment");
      assert.ok(enMediaCheck.mergedFetch?.contentType.toLowerCase().includes("audio/mpeg"), "Merged MP3 must serve audio/mpeg");
      if (cfg.expectedMergedBytes) {
        assert.equal(enMediaCheck.mergedFetch?.byteLength, cfg.expectedMergedBytes, "Merged MP3 byte length must match seeded export");
      }
      assert.equal(enMediaCheck.chFetch?.status, 200, "Chapter MP3 download must return HTTP 200");
      if (cfg.expectedChapterBytes) {
        assert.equal(enMediaCheck.chFetch?.byteLength, cfg.expectedChapterBytes, "Chapter MP3 byte length must match seeded chapter");
      }
      assert.equal(enMediaCheck.audioError, null, "Audio player must load real English MP3 without error");
      assert.ok(enMediaCheck.audioReadyState >= 1, `Expected loaded audio metadata, got readyState=${enMediaCheck.audioReadyState}`);

      // Open Phase 3 and verify positive English eSpeak catalog + compact engine override + 0 retired rights badges
      await selectStudioPhase(session, "assign_voices");
      await session.waitFor(
        `Boolean(document.querySelector("#phase-voices-view:not([hidden]) .pv-edition-engine-row:not([hidden]) [data-pv-edition-engine-select]"))
          && document.querySelectorAll('#phase-voices-view .pv-single-voice-select option[value]:not([value=""])').length >= 1`,
        { timeoutMs: 8000, label: "Phase 3 shows engine selector and positive English eSpeak voice catalog" },
      );
      const enPhase3 = await session.evalJs(`(() => ({
        pvEngineValue: document.querySelector("#phase-voices-view [data-pv-edition-engine-select]")?.value || "",
        rightsBadges: document.querySelectorAll("#phase-voices-view .pv-chip-rights-ok, #phase-voices-view .pv-chip-rights-warn").length,
        hasPurposeSelect: Boolean(document.getElementById("edition-purpose-select")),
        hasRightsPill: Boolean(document.getElementById("edition-rights-pill")),
        hasRightsNote: Boolean(document.getElementById("edition-rights-note")),
        singleVoiceOptions: Array.from(document.querySelectorAll('#phase-voices-view .pv-single-voice-select option[value]:not([value=""])')).map((o) => ({
          value: o.value,
          text: o.textContent.trim(),
        })),
        singleApplyDisabled: Boolean(document.querySelector('#phase-voices-view [data-pv-single-action="apply"]')?.disabled),
      }))()`);
      assert.equal(enPhase3.pvEngineValue, "espeak", "Phase 3 compact engine selector must reflect active espeak override");
      assert.equal(enPhase3.rightsBadges, 0, "Phase 3 must not show retired commercial rights badges");
      assert.equal(enPhase3.hasPurposeSelect, false);
      assert.equal(enPhase3.hasRightsPill, false);
      assert.equal(enPhase3.hasRightsNote, false);
      assert.ok(enPhase3.singleVoiceOptions.length >= 1, `Expected positive English eSpeak voices in Phase 3 catalog: ${JSON.stringify(enPhase3.singleVoiceOptions)}`);
      assert.equal(enPhase3.singleApplyDisabled, false, "Single-voice apply button must be enabled when English eSpeak voices are listed");

      // 6) Multi-language per-edition engine override + reopening legacy project (zh had unknown/corrupt legacy purpose)
      await chooseAudioVersion(session, "zh");
      await session.waitFor(
        `document.getElementById("edition-language-select")?.value === "zh"
          && document.getElementById("edition-tts-engine-select")?.value === "auto"`,
        { timeoutMs: 8000, label: "Switching to zh opens cleanly with independent auto engine override" },
      );
      const zhEngineBefore = await session.evalJs(`(() => ({
        value: document.getElementById("edition-tts-engine-select")?.value || "",
        options: Array.from(document.getElementById("edition-tts-engine-select")?.options || []).map((o) => o.value),
        hasPurposeSelect: Boolean(document.getElementById("edition-purpose-select")),
        hasRightsPill: Boolean(document.getElementById("edition-rights-pill")),
        hasRightsNote: Boolean(document.getElementById("edition-rights-note")),
      }))()`);
      assert.equal(zhEngineBefore.value, "auto", "Mandarin edition engine override must stay independent from English override");
      assert.ok(zhEngineBefore.options.includes("espeak"), `Expected espeak in live zh engine choices: ${JSON.stringify(zhEngineBefore.options)}`);
      assert.equal(zhEngineBefore.options.includes("supertonic"), false, "Supertonic 3 must NOT be listed for Mandarin");
      assert.equal(zhEngineBefore.hasPurposeSelect, false);
      assert.equal(zhEngineBefore.hasRightsPill, false);
      assert.equal(zhEngineBefore.hasRightsNote, false);

      // Pin zh edition to espeak as well, then reload browser to verify reopening legacy project preserves both overrides cleanly
      await session.evalJs(`(() => {
        const sel = document.getElementById("edition-tts-engine-select");
        sel.value = "espeak";
        sel.dispatchEvent(new Event("change", { bubbles: true }));
      })()`);
      await session.waitFor(
        `document.getElementById("edition-tts-engine-select")?.value === "espeak" && !document.getElementById("edition-tts-engine-select")?.disabled`,
        { timeoutMs: 8000, label: "Real backend persists per-edition tts_engine override=espeak for zh" },
      );

      await session.reload();
      await session.waitFor(
        `!document.getElementById("edition-bar")?.hidden
          && document.getElementById("edition-language-select")?.value === "zh"
          && document.getElementById("edition-tts-engine-select")?.value === "espeak"`,
        { timeoutMs: 12000, label: "Reopening legacy project restores zh edition and espeak override cleanly" },
      );
      const afterReopenZh = await session.evalJs(`(() => ({
        hasPurposeSelect: Boolean(document.getElementById("edition-purpose-select")),
        hasRightsPill: Boolean(document.getElementById("edition-rights-pill")),
        hasRightsNote: Boolean(document.getElementById("edition-rights-note")),
      }))()`);
      assert.equal(afterReopenZh.hasPurposeSelect, false);
      assert.equal(afterReopenZh.hasRightsPill, false);
      assert.equal(afterReopenZh.hasRightsNote, false);

      // Restore zh back to Auto, then exercise new non-Latin (ja) and Latin (fr) targets end-to-end
      await session.evalJs(`(() => {
        const sel = document.getElementById("edition-tts-engine-select");
        sel.value = "auto";
        sel.dispatchEvent(new Event("change", { bubbles: true }));
      })()`);
      await session.waitFor(
        `document.getElementById("edition-tts-engine-select")?.value === "auto" && !document.getElementById("edition-tts-engine-select")?.disabled`,
        { timeoutMs: 8000, label: "Real backend clears zh per-edition override back to auto" },
      );

      // 7) Non-Latin target (ja): picker -> translated reader -> per-edition espeak override -> Phase 3 voices -> real audio
      await selectPhaseTab(session, 0, "analyze");
      await chooseAudioVersion(session, "ja");
      await session.waitFor(
        `document.getElementById("edition-language-select")?.value === "ja"
          && Array.from(document.querySelectorAll("#reader-cards .reader-card-text")).some((el) => (el.textContent || "").includes("朝の空"))
          && !document.getElementById("download-merged-link")?.hidden`,
        { timeoutMs: 10000, label: "Switched edition to ja with translated Japanese reader and merged download" },
      );
      const jaCheck = await session.evalJs(`(() => ({
        modeText: document.getElementById("edition-mode-badge")?.textContent.trim() || "",
        engineVal: document.getElementById("edition-tts-engine-select")?.value || "",
        engineOpts: Array.from(document.getElementById("edition-tts-engine-select")?.options || []).map((o) => o.value),
        hasPurposeSelect: Boolean(document.getElementById("edition-purpose-select")),
        hasRightsPill: Boolean(document.getElementById("edition-rights-pill")),
        hasRightsNote: Boolean(document.getElementById("edition-rights-note")),
      }))()`);
      assert.notEqual(jaCheck.modeText, "Đọc nguyên tác", `ja must be in translate mode, got: ${jaCheck.modeText}`);
      assert.equal(jaCheck.engineVal, "auto", "ja per-edition engine must start at auto");
      assert.ok(jaCheck.engineOpts.includes("espeak"), `Expected espeak in live ja engine choices: ${JSON.stringify(jaCheck.engineOpts)}`);
      assert.equal(jaCheck.engineOpts.includes("supertonic"), false, "Supertonic 3 must NOT be listed for ja");
      assert.equal(jaCheck.engineOpts.includes("vieneu"), false, "VieNeu must NOT be listed for ja");
      assert.equal(jaCheck.hasPurposeSelect, false);
      assert.equal(jaCheck.hasRightsPill, false);
      assert.equal(jaCheck.hasRightsNote, false);

      await session.evalJs(`(() => {
        const sel = document.getElementById("edition-tts-engine-select");
        sel.value = "espeak";
        sel.dispatchEvent(new Event("change", { bubbles: true }));
      })()`);
      await session.waitFor(
        `document.getElementById("edition-tts-engine-select")?.value === "espeak" && !document.getElementById("edition-tts-engine-select")?.disabled`,
        { timeoutMs: 8000, label: "Real backend persists per-edition tts_engine override=espeak for ja" },
      );
      await verifyEditionMediaAndAudio(session, "ja", cfg.expectedJaMergedBytes, cfg.expectedJaChapterBytes);

      await selectPhaseTab(session, 2, "assign_voices");
      await session.waitFor(
        `Boolean(document.querySelector("#phase-voices-view:not([hidden]) [data-pv-edition-engine-select]"))
          && document.querySelectorAll('#phase-voices-view .pv-single-voice-select option[value]:not([value=""])').length >= 1`,
        { timeoutMs: 8000, label: "Phase 3 shows positive Japanese eSpeak voices" },
      );
      const jaPhase3 = await session.evalJs(`(() => ({
        pvEngineValue: document.querySelector("#phase-voices-view [data-pv-edition-engine-select]")?.value || "",
        rightsBadges: document.querySelectorAll("#phase-voices-view .pv-chip-rights-ok, #phase-voices-view .pv-chip-rights-warn").length,
        voiceIds: Array.from(document.querySelectorAll('#phase-voices-view .pv-single-voice-select option[value]:not([value=""])')).map((o) => o.value),
      }))()`);
      assert.equal(jaPhase3.pvEngineValue, "espeak");
      assert.equal(jaPhase3.rightsBadges, 0);
      assert.ok(jaPhase3.voiceIds.length >= 1 && jaPhase3.voiceIds.every((id) => id.includes("ja")), `Expected Japanese-only eSpeak voices in Phase 3, got ${JSON.stringify(jaPhase3.voiceIds)}`);

      await session.evalJs(`(() => {
        const sel = document.getElementById("edition-tts-engine-select");
        sel.value = "auto";
        sel.dispatchEvent(new Event("change", { bubbles: true }));
      })()`);
      await session.waitFor(
        `document.getElementById("edition-tts-engine-select")?.value === "auto" && !document.getElementById("edition-tts-engine-select")?.disabled`,
        { timeoutMs: 8000, label: "Real backend clears ja per-edition override back to auto" },
      );

      // 8) Latin target (fr): picker -> translated reader -> per-edition espeak override -> Phase 3 voices -> real audio -> reload
      await selectPhaseTab(session, 0, "analyze");
      await chooseAudioVersion(session, "fr");
      await session.waitFor(
        `document.getElementById("edition-language-select")?.value === "fr"
          && Array.from(document.querySelectorAll("#reader-cards .reader-card-text")).some((el) => (el.textContent || "").includes("vallée paisible"))
          && !document.getElementById("download-merged-link")?.hidden`,
        { timeoutMs: 10000, label: "Switched edition to fr with translated accented French reader and merged download" },
      );
      const frCheck = await session.evalJs(`(() => ({
        modeText: document.getElementById("edition-mode-badge")?.textContent.trim() || "",
        engineVal: document.getElementById("edition-tts-engine-select")?.value || "",
        engineOpts: Array.from(document.getElementById("edition-tts-engine-select")?.options || []).map((o) => o.value),
        hasPurposeSelect: Boolean(document.getElementById("edition-purpose-select")),
        hasRightsPill: Boolean(document.getElementById("edition-rights-pill")),
        hasRightsNote: Boolean(document.getElementById("edition-rights-note")),
      }))()`);
      assert.notEqual(frCheck.modeText, "Đọc nguyên tác", `fr must be in translate mode, got: ${frCheck.modeText}`);
      assert.equal(frCheck.engineVal, "auto", "fr per-edition engine must start at auto");
      assert.ok(frCheck.engineOpts.includes("espeak"), `Expected espeak in live fr engine choices: ${JSON.stringify(frCheck.engineOpts)}`);
      assert.equal(frCheck.engineOpts.includes("supertonic"), false, "Supertonic 3 must NOT be listed for fr");
      assert.equal(frCheck.engineOpts.includes("vieneu"), false, "VieNeu must NOT be listed for fr");
      assert.equal(frCheck.hasPurposeSelect, false);
      assert.equal(frCheck.hasRightsPill, false);
      assert.equal(frCheck.hasRightsNote, false);

      await session.evalJs(`(() => {
        const sel = document.getElementById("edition-tts-engine-select");
        sel.value = "espeak";
        sel.dispatchEvent(new Event("change", { bubbles: true }));
      })()`);
      await session.waitFor(
        `document.getElementById("edition-tts-engine-select")?.value === "espeak" && !document.getElementById("edition-tts-engine-select")?.disabled`,
        { timeoutMs: 8000, label: "Real backend persists per-edition tts_engine override=espeak for fr" },
      );
      await verifyEditionMediaAndAudio(session, "fr", cfg.expectedFrMergedBytes, cfg.expectedFrChapterBytes);

      await selectPhaseTab(session, 2, "assign_voices");
      await session.waitFor(
        `Boolean(document.querySelector("#phase-voices-view:not([hidden]) [data-pv-edition-engine-select]"))
          && document.querySelectorAll('#phase-voices-view .pv-single-voice-select option[value]:not([value=""])').length >= 1`,
        { timeoutMs: 8000, label: "Phase 3 shows positive French eSpeak voices" },
      );
      const frPhase3 = await session.evalJs(`(() => ({
        pvEngineValue: document.querySelector("#phase-voices-view [data-pv-edition-engine-select]")?.value || "",
        rightsBadges: document.querySelectorAll("#phase-voices-view .pv-chip-rights-ok, #phase-voices-view .pv-chip-rights-warn").length,
        voiceIds: Array.from(document.querySelectorAll('#phase-voices-view .pv-single-voice-select option[value]:not([value=""])')).map((o) => o.value),
      }))()`);
      assert.equal(frPhase3.pvEngineValue, "espeak");
      assert.equal(frPhase3.rightsBadges, 0);
      assert.ok(frPhase3.voiceIds.length >= 1 && frPhase3.voiceIds.every((id) => id.includes("fr")), `Expected French-only eSpeak voices in Phase 3, got ${JSON.stringify(frPhase3.voiceIds)}`);

      // Reload on fr to confirm persistence of new edition & override cleanly
      await session.reload();
      await session.waitFor(
        `!document.getElementById("edition-bar")?.hidden
          && document.getElementById("edition-language-select")?.value === "fr"
          && document.getElementById("edition-tts-engine-select")?.value === "espeak"`,
        { timeoutMs: 12000, label: "Reloading preserves fr edition and espeak override cleanly" },
      );
      await session.evalJs(`(() => {
        const sel = document.getElementById("edition-tts-engine-select");
        sel.value = "auto";
        sel.dispatchEvent(new Event("change", { bubbles: true }));
      })()`);
      await session.waitFor(
        `document.getElementById("edition-tts-engine-select")?.value === "auto" && !document.getElementById("edition-tts-engine-select")?.disabled`,
        { timeoutMs: 8000, label: "Real backend clears fr per-edition override back to auto" },
      );

      // Switch back to en -> en override is STILL espeak and merged download STILL available
      await chooseAudioVersion(session, "en");
      await session.waitFor(
        `document.getElementById("edition-language-select")?.value === "en"
          && document.getElementById("edition-tts-engine-select")?.value === "espeak"
          && !document.getElementById("download-merged-link")?.hidden`,
        { timeoutMs: 10000, label: "Switching back to en preserves en espeak override and merged download after zh/ja/fr checks" },
      );

      // Restore en override back to Auto via sidebar selector
      await session.evalJs(`(() => {
        const sel = document.getElementById("edition-tts-engine-select");
        sel.value = "auto";
        sel.dispatchEvent(new Event("change", { bubbles: true }));
      })()`);
      await session.waitFor(
        `document.getElementById("edition-tts-engine-select")?.value === "auto" && !document.getElementById("edition-tts-engine-select")?.disabled`,
        { timeoutMs: 8000, label: "Real backend clears en per-edition override back to auto" },
      );

      // 9) Non-English source -> non-English target browser journey (Japanese original -> direct French target + arbitrary BCP47 input 'ar')
      if (cfg.jaSourceProjectId) {
        await session.evalJs(`(() => {
          const tile = document.querySelector('#project-list [data-project-key="${cfg.jaSourceProjectId}"] .rail-project-tile');
          if (!tile) throw new Error("Missing ja-source-book tile in project rail");
          tile.click();
        })()`);
        await session.waitFor(
          `document.querySelector('#project-list [data-project-key="${cfg.jaSourceProjectId}"] .rail-project-tile.is-active')
            && document.getElementById("edition-source-bar")?.classList.contains("is-unconfirmed")`,
          { timeoutMs: 10000, label: "Opened Japanese Original Story with unconfirmed source warning" },
        );

        // Manually confirm non-English source language as Japanese ('ja')
        await session.evalJs(`(() => {
          const srcSel = document.getElementById("edition-source-select");
          srcSel.value = "ja";
          srcSel.dispatchEvent(new Event("change", { bubbles: true }));
          document.getElementById("edition-source-confirm-btn").click();
        })()`);
        await session.waitFor(
          `document.getElementById("edition-source-bar")?.classList.contains("is-confirmed")
            && (document.getElementById("edition-source-status")?.textContent || "").includes("Tiếng Nhật")`,
          { timeoutMs: 10000, label: "Confirmed non-English source language as Japanese (ja)" },
        );

        // Confirming the source turns the earlier Japanese render into a previous export.
        await selectPhaseTab(session, 0, "analyze");
        await chooseAudioVersion(session, "ja");
        await session.waitFor(
          `document.getElementById("edition-language-select")?.value === "ja"
            && document.getElementById("edition-mode-badge")?.textContent.trim() === "Đọc nguyên tác"
            && Array.from(document.querySelectorAll("#reader-cards .reader-card-text")).some((el) => (el.textContent || "").includes("提灯の明かり"))`,
          { timeoutMs: 10000, label: "Japanese original enters Read Original mode and displays persisted Japanese text" },
        );
        await session.waitFor(
          `document.querySelector('#download-previous-export-link:not([hidden])[href*="language=ja"]')
            && document.getElementById("download-merged-link")?.hidden`,
          { timeoutMs: 10000, label: "Previous Japanese recording is available after the source correction" },
        );
        const previousJapanese = await session.evalJs(`(async () => {
          const link = document.getElementById("download-previous-export-link");
          const response = await fetch(link.href);
          return { status: response.status, size: (await response.arrayBuffer()).byteLength };
        })()`);
        assert.deepEqual(previousJapanese, { status: 200, size: cfg.expectedJaSrcJaMergedBytes });

        // Switch target directly to 'fr' (non-English ja source -> non-English fr target, no English pivot)
        await chooseAudioVersion(session, "fr");
        await session.waitFor(
          `document.getElementById("edition-language-select")?.value === "fr"
            && document.getElementById("edition-mode-badge")?.textContent.includes("Tiếng Pháp")
            && Array.from(document.querySelectorAll("#reader-cards .reader-card-text")).some((el) => (el.textContent || "").includes("La lueur de la lanterne"))`,
          { timeoutMs: 10000, label: "Direct ja -> fr edition displays persisted French translation" },
        );
        await session.evalJs(`(() => {
          const sel = document.getElementById("edition-tts-engine-select");
          sel.value = "espeak";
          sel.dispatchEvent(new Event("change", { bubbles: true }));
        })()`);
        await session.waitFor(
          `document.getElementById("edition-tts-engine-select")?.value === "espeak" && !document.getElementById("edition-tts-engine-select")?.disabled`,
          { timeoutMs: 8000, label: "Pinned espeak engine for ja -> fr edition" },
        );
        await verifyEditionMediaAndAudio(session, "fr", cfg.expectedJaSrcFrMergedBytes, cfg.expectedJaSrcFrChapterBytes);

        await selectPhaseTab(session, 2, "assign_voices");
        await session.waitFor(
          `document.querySelectorAll('#phase-voices-view .pv-single-voice-select option[value]:not([value=""])').length >= 1`,
          { timeoutMs: 8000, label: "Phase 3 lists French-only eSpeak voices for ja -> fr" },
        );
        const jaToFrVoiceIds = await session.evalJs(`Array.from(document.querySelectorAll('#phase-voices-view .pv-single-voice-select option[value]:not([value=""])')).map((o) => o.value)`);
        assert.ok(jaToFrVoiceIds.length >= 1 && jaToFrVoiceIds.every((id) => id.includes("fr")), `Expected French-only voices for ja -> fr, got ${JSON.stringify(jaToFrVoiceIds)}`);

        // Reload browser to verify persisted non-English source (ja) and persisted French target (fr) survive reload
        await session.reload();
        await session.waitFor(
          `!document.getElementById("edition-bar")?.hidden
            && document.getElementById("edition-language-select")?.value === "fr"
            && (document.getElementById("edition-source-status")?.textContent || "").includes("Tiếng Nhật")
            && document.getElementById("edition-tts-engine-select")?.value === "espeak"`,
          { timeoutMs: 12000, label: "Reloading ja-source-book preserves confirmed ja source, fr target, and espeak override" },
        );

        // Verify arbitrary BCP47 volume source ('ar') works via 'other' while selectable output targets stay the 14 canonical editions
        await session.evalJs(`document.getElementById("edition-source-edit-toggle").click()`);
        await session.waitFor(`!document.getElementById("edition-source-controls")?.hidden`);
        await session.evalJs(`(() => {
          const srcSel = document.getElementById("edition-source-select");
          srcSel.value = "other";
          srcSel.dispatchEvent(new Event("change", { bubbles: true }));
        })()`);
        await session.waitFor(`!document.getElementById("edition-source-custom-input")?.hidden`);
        await session.evalJs(`(() => {
          const inp = document.getElementById("edition-source-custom-input");
          inp.value = "ar";
          inp.dispatchEvent(new Event("input", { bubbles: true }));
          document.getElementById("edition-source-confirm-btn").click();
        })()`);
        await session.waitFor(
          `document.getElementById("edition-source-bar")?.classList.contains("is-confirmed")
            && Boolean(document.getElementById("edition-source-controls")?.hidden)
            && !((document.getElementById("edition-source-status")?.textContent || "").includes("Tiếng Nhật"))`,
          { timeoutMs: 10000, label: "Arbitrary BCP47 source 'ar' persisted on volume" },
        );
        const arSourceCheck = await session.evalJs(`(() => {
          const langSel = document.getElementById("edition-add-language-select");
          return {
            sourceStatus: document.getElementById("edition-source-status")?.textContent.trim() || "",
            targetOptions: Array.from(langSel?.options || langSel?.querySelectorAll("option") || []).map((o) => o.value),
          };
        })()`);
        assert.deepEqual(arSourceCheck.targetOptions, CANONICAL_LANGUAGES, "Output targets must stay exact 14 canonical editions when source is arbitrary BCP47 'ar'");
        assert.equal(arSourceCheck.targetOptions.includes("ar"), false, "Arbitrary source 'ar' must not be injected as an unsupported output target");

        // Restore source back to Japanese ('ja') so persisted state stays ja -> fr
        await session.evalJs(`document.getElementById("edition-source-edit-toggle").click()`);
        await session.waitFor(`!document.getElementById("edition-source-controls")?.hidden`);
        await session.evalJs(`(() => {
          const srcSel = document.getElementById("edition-source-select");
          srcSel.value = "ja";
          srcSel.dispatchEvent(new Event("change", { bubbles: true }));
          document.getElementById("edition-source-confirm-btn").click();
        })()`);
        await session.waitFor(
          `(document.getElementById("edition-source-status")?.textContent || "").includes("Tiếng Nhật")
            && Boolean(document.getElementById("edition-source-controls")?.hidden)`,
          { timeoutMs: 10000, label: "Restored volume source back to Japanese (ja)" },
        );
      }

      session.assertNoErrors("espeak-settings");
      console.log("ESPEAK_SETTINGS_E2E_OK");
    },
  );
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
