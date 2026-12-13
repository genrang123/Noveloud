import assert from "node:assert/strict";
import { withBrowserSession } from "./cdp_harness.mjs";
import { chooseAudioVersion, selectStudioPhase } from "./audio_version_helpers.mjs";

const cfg = JSON.parse(process.argv[2] || "{}");
assert.ok(cfg.url, "Expected base URL");
assert.ok(cfg.chromeBin, "Expected Chrome/Edge binary");

const CANONICAL_LANGUAGES = Array.isArray(cfg.expectedCanonicalLanguages) && cfg.expectedCanonicalLanguages.length > 0
  ? cfg.expectedCanonicalLanguages
  : ["vi", "en", "zh", "ja", "ko", "fr", "de", "es", "it", "pt", "ru", "hi", "th", "id"];

async function selectPhaseTab(session, _index, value) {
  await selectStudioPhase(session, value);
}

async function main() {
  await withBrowserSession(
    {
      chromeBin: cfg.chromeBin,
      viewport: { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false },
      sessionLabel: "multilingual-workflow",
    },
    async (session) => {
      await session.navigate(cfg.url);
    // 1) Wait for initial load with unconfirmed source language on en edition
    await session.waitFor(`(() => { const b = document.getElementById("edition-bar"); return Boolean(b && !b.hidden && document.querySelector("#reader-cards .reader-card")); })()`);
    const initial = await session.evalJs(`(() => {
      const bar = document.getElementById("edition-bar");
      const sel = document.getElementById("edition-language-select");
      const srcRow = document.getElementById("edition-source-bar");
      const primaryBtn = document.getElementById("primary-action-btn");
      const langOpts = Array.from(sel?.options || sel?.querySelectorAll("option") || []).map((o) => o.value);
      return {
        langVal: sel?.value || "",
        langOpts,
        addOptions: Array.from(document.getElementById("edition-add-language-select")?.options || []).map((o) => o.value),
        hasPurposeSelect: Boolean(document.getElementById("edition-purpose-select")),
        hasRightsPill: Boolean(document.getElementById("edition-rights-pill")),
        hasRightsNote: Boolean(document.getElementById("edition-rights-note")),
        sourceUnconfirmed: srcRow?.classList.contains("is-unconfirmed") || false,
        sourceStatus: document.getElementById("edition-source-status")?.textContent.trim() || "",
        primaryDisabled: Boolean(primaryBtn?.disabled || primaryBtn?.hasAttribute("disabled")),
        textareasAtRest: document.querySelectorAll("#reader-cards textarea").length,
        barVisible: Boolean(bar && !bar.hidden),
      };
    })()`);
    assert.equal(initial.barVisible, true);
    assert.equal(initial.langVal, "en");
    assert.deepEqual(
      initial.langOpts,
      ["en"],
      "Audio version selector must show only persisted versions",
    );
    assert.deepEqual(initial.addOptions, CANONICAL_LANGUAGES, "Add language exposes the supported output catalog");
    assert.equal(initial.hasPurposeSelect, false, "Retired purpose selector must not exist in DOM");
    assert.equal(initial.hasRightsPill, false, "Retired rights pill must not exist in DOM");
    assert.equal(initial.hasRightsNote, false, "Retired rights note must not exist in DOM");
    assert.equal(initial.sourceUnconfirmed, true, "Unconfirmed source volume must show warning row");
    assert.equal(initial.primaryDisabled, true, "Primary run button must stay disabled until source language is confirmed");
    assert.equal(initial.textareasAtRest, 0, "Reader cards must have 0 textareas at rest");

    // 2) Confirm source language using 'other' -> real BCP47 code 'en-GB' (never persists 'other')
    await session.evalJs(`(() => {
      const sel = document.getElementById("edition-source-select");
      sel.value = "other";
      sel.dispatchEvent(new Event("change", { bubbles: true }));
    })()`);
    const customShown = await session.evalJs(`(() => {
      const inp = document.getElementById("edition-source-custom-input");
      const btn = document.getElementById("edition-source-confirm-btn");
      return { inputHidden: Boolean(inp?.hidden), confirmDisabledEmpty: Boolean(btn?.disabled) };
    })()`);
    assert.equal(customShown.inputHidden, false, "Selecting 'other' must reveal BCP47 input");
    assert.equal(customShown.confirmDisabledEmpty, true, "Confirm must remain disabled until valid BCP47 code is entered");

    // Typing literal 'other' stays invalid; typing 'en-GB' enables confirmation
    await session.evalJs(`(() => {
      const inp = document.getElementById("edition-source-custom-input");
      inp.value = "other";
      inp.dispatchEvent(new Event("input", { bubbles: true }));
    })()`);
    assert.equal(
      await session.evalJs(`Boolean(document.getElementById("edition-source-confirm-btn")?.disabled)`),
      true,
      "Literal 'other' must never be accepted as a BCP47 code",
    );

    await session.evalJs(`(() => {
      const inp = document.getElementById("edition-source-custom-input");
      inp.value = "en-GB";
      inp.dispatchEvent(new Event("input", { bubbles: true }));
      document.getElementById("edition-source-confirm-btn").click();
    })()`);

    await session.waitFor(`document.getElementById("edition-source-bar")?.classList.contains("is-confirmed")`);
    const afterConfirm = await session.evalJs(`(() => ({
      modeText: document.getElementById("edition-mode-badge")?.textContent.trim() || "",
      sourceStatus: document.getElementById("edition-source-status")?.textContent.trim() || "",
      sourceControlsHidden: Boolean(document.getElementById("edition-source-controls")?.hidden),
      phaseValues: Array.from(document.getElementById("phase-strip")?.querySelectorAll("option") || []).map((option) => option.value),
      sourceToggleHidden: Boolean(document.getElementById("edition-source-edit-toggle")?.hidden),
      mergedHref: document.getElementById("download-merged-link")?.getAttribute("href") || "",
      mergedText: document.getElementById("download-merged-link")?.textContent.trim() || "",
      cardText0: document.querySelector('#reader-cards .reader-card[data-span-id="101"] .reader-card-text')?.textContent.trim() || "",
    }))()`);
    assert.equal(afterConfirm.modeText, "Đọc nguyên tác", "en-GB source with en edition must enter Read Original mode");
    assert.deepEqual(afterConfirm.phaseValues, ["analyze", "assign_voices", "synthesize_audio", "merge_export"], "Original versions use four visible phases");
    assert.ok(afterConfirm.sourceStatus.includes("en-GB"), `Expected en-GB in source status: ${afterConfirm.sourceStatus}`);
    assert.equal(afterConfirm.sourceControlsHidden, true, "Confirmed source controls should collapse behind Đổi disclosure");
    assert.equal(afterConfirm.sourceToggleHidden, false, "Confirmed source must expose concise Đổi toggle");
    assert.ok(afterConfirm.mergedHref.includes("language=en"), `Expected en-qualified merged URL: ${afterConfirm.mergedHref}`);
    assert.ok(afterConfirm.mergedText.includes("Tiếng Anh (Mỹ)"), `Expected per-language download label: ${afterConfirm.mergedText}`);
    assert.ok(afterConfirm.cardText0.includes("colour"), "Original mode must preserve UK English spelling");

    // Verify clicking Đổi reveals source controls and Đóng collapses them again
    await session.evalJs(`document.getElementById("edition-source-edit-toggle").click()`);
    await session.waitFor(`!document.getElementById("edition-source-controls")?.hidden`);
    await session.evalJs(`document.getElementById("edition-source-edit-toggle").click()`);
    await session.waitFor(`Boolean(document.getElementById("edition-source-controls")?.hidden)`);

    // 3) Switch edition language to 'zh' (zero AI calls) and verify zh qualified download + reader + no purpose/rights UI
    await chooseAudioVersion(session, "zh");
    await session.waitFor(`document.getElementById("edition-language-select")?.value === "zh" && document.querySelector('#reader-cards .reader-card[data-span-id="101"] .reader-card-text')?.textContent.includes("你好")`);
    const zhState = await session.evalJs(`(() => ({
      modeText: document.getElementById("edition-mode-badge")?.textContent.trim() || "",
      mergedHref: document.getElementById("download-merged-link")?.getAttribute("href") || "",
      mergedText: document.getElementById("download-merged-link")?.textContent.trim() || "",
      hasPurposeSelect: Boolean(document.getElementById("edition-purpose-select")),
      hasRightsPill: Boolean(document.getElementById("edition-rights-pill")),
      hasRightsNote: Boolean(document.getElementById("edition-rights-note")),
      zhEngineOpts: Array.from(document.getElementById("edition-tts-engine-select")?.options || []).map((o) => o.value),
      phaseValues: Array.from(document.getElementById("phase-strip")?.querySelectorAll("option") || []).map((option) => option.value),
    }))()`);
    assert.ok(zhState.modeText.includes("Quan thoại"), `Expected translate mode for zh: ${zhState.modeText}`);
    assert.deepEqual(zhState.phaseValues, ["analyze", "translate", "assign_voices", "synthesize_audio", "merge_export"], "Translated versions retain the translation editor phase");
    assert.ok(zhState.mergedHref.includes("language=zh"), `Expected zh-qualified merged URL: ${zhState.mergedHref}`);
    assert.ok(zhState.mergedText.includes("Quan thoại"), `Expected zh download label: ${zhState.mergedText}`);
    assert.equal(zhState.hasPurposeSelect, false, "Retired purpose selector must remain absent on zh edition");
    assert.equal(zhState.hasRightsPill, false, "Retired rights pill must remain absent on zh edition");
    assert.equal(zhState.hasRightsNote, false, "Retired rights note must remain absent on zh edition");
    assert.equal(zhState.zhEngineOpts.includes("supertonic"), false, "Supertonic 3 must NOT be listed for Mandarin");

    // 3b) Test per-edition engine override in sidebar Voices area (espeak -> back to auto)
    await session.evalJs(`(() => {
      const sel = document.getElementById("edition-tts-engine-select");
      sel.value = "espeak";
      sel.dispatchEvent(new Event("change", { bubbles: true }));
    })()`);
    await session.waitFor(`document.getElementById("edition-tts-engine-select")?.value === "espeak" && !document.getElementById("edition-tts-engine-select")?.disabled`);
    await session.evalJs(`(() => {
      const sel = document.getElementById("edition-tts-engine-select");
      sel.value = "auto";
      sel.dispatchEvent(new Event("change", { bubbles: true }));
    })()`);
    await session.waitFor(`document.getElementById("edition-tts-engine-select")?.value === "auto" && !document.getElementById("edition-tts-engine-select")?.disabled`);

    // 4) Edit individual sentence in Reader, preview ACTUAL edited text, then save -> Previous Export (playable & downloadable) + Needs Rebuild
    await session.evalJs(`(() => {
      const btn = document.querySelector('#reader-cards .reader-card[data-span-id="101"] [data-reader-sentence-action="edit"]');
      btn.click();
    })()`);
    await session.waitFor(`Boolean(document.querySelector('#reader-cards .reader-edit-textarea'))`);
    await session.evalJs(`(() => {
      const ta = document.querySelector('#reader-cards .reader-edit-textarea');
      ta.value = "你好，修订版。";
      ta.dispatchEvent(new Event("input", { bubbles: true }));
      document.querySelector('#reader-cards [data-reader-sentence-action="preview"]').click();
    })()`);
    await session.waitFor(`Boolean(document.querySelector('audio.reader-preview-audio')?.getAttribute("src"))`);
    const previewAudioSrc = await session.evalJs(`document.querySelector('audio.reader-preview-audio')?.getAttribute("src") || ""`);
    assert.ok(previewAudioSrc.includes("/api/projects/ml-demo/"), `Expected local preview audio URL, got: ${previewAudioSrc}`);

    await session.evalJs(`document.querySelector('#reader-cards [data-reader-sentence-action="save"]').click()`);
    await session.waitFor(`!document.querySelector('#reader-cards .reader-edit-textarea') && document.querySelector('#reader-cards .reader-card[data-span-id="101"] .reader-card-text')?.textContent.includes("修订版")`);
    await session.waitFor(`(() => { const el = document.getElementById("output-previous-export"); return Boolean(el && !el.hidden); })()`);

    const afterEdit = await session.evalJs(`(() => ({
      editedChip: document.querySelector('#reader-cards .reader-card[data-span-id="101"] .reader-status-chip.is-edited')?.textContent.trim() || "",
      rebuildPillHidden: Boolean(document.getElementById("edition-rebuild-pill")?.hidden),
      prevBadge: document.getElementById("previous-export-badge")?.textContent.trim() || "",
      prevRebuildHidden: Boolean(document.getElementById("previous-export-rebuild-note")?.hidden),
      prevDownloadHidden: Boolean(document.getElementById("download-previous-export-link")?.hidden),
      prevDownloadHref: document.getElementById("download-previous-export-link")?.getAttribute("href") || "",
      prevCaption: document.getElementById("previous-export-caption")?.textContent.trim() || "",
      chapterMeta: document.querySelector('#chapter-list .chapter-item[data-chapter-id="1"] .chapter-item-meta')?.textContent.trim() || "",
    }))()`);
    assert.equal(afterEdit.editedChip, "Đã sửa tay");
    assert.equal(afterEdit.rebuildPillHidden, false, "Edition bar must show Cần tạo lại");
    assert.ok(afterEdit.prevBadge.includes("Bản xuất trước"), `Expected Bản xuất trước badge: ${afterEdit.prevBadge}`);
    assert.equal(afterEdit.prevRebuildHidden, false, "Previous export box must show Cần tạo lại");
    assert.equal(afterEdit.prevDownloadHidden, false, "Previous export download must stay available in normal workflow");
    assert.ok(
      afterEdit.prevDownloadHref.includes("language=zh") && afterEdit.prevDownloadHref.includes("previous=1"),
      `Expected zh previous export download URL, got: ${afterEdit.prevDownloadHref}`,
    );
    assert.ok(!/thương mại|Để bán/i.test(afterEdit.prevCaption), `Retired commercial text must not appear in previous export caption: ${afterEdit.prevCaption}`);
    assert.ok(afterEdit.chapterMeta.includes("Cần tạo lại"), `Expected chapter meta rebuild tag: ${afterEdit.chapterMeta}`);

    // Play previous export -> player dock badge shows Bản xuất trước and audio element loads local MP3
    await session.evalJs(`document.getElementById("play-previous-export-btn").click()`);
    await session.waitFor(`(() => { const d = document.getElementById("listening-dock"); const b = document.getElementById("player-track-badge"); return Boolean(d && !d.hidden && b && b.textContent.includes("Bản xuất trước")); })()`);

    // 5) Switch to Phase 2 (translate) and resolve stale manual edit (Cần xem lại -> Giữ bản sửa)
    await selectStudioPhase(session, "translate");
    await session.waitFor(`Boolean(document.querySelector('#phase-translation-view .pt-row[data-span-id="102"] .pt-review-box'))`);
    const reviewBefore = await session.evalJs(`(() => {
      const row = document.querySelector('#phase-translation-view .pt-row[data-span-id="102"]');
      return {
        reviewChip: row.querySelector(".pt-status-chip.is-review")?.textContent.trim() || "",
        candidateText: row.querySelector(".pt-review-candidate")?.textContent.trim() || "",
      };
    })()`);
    assert.equal(reviewBefore.reviewChip, "Cần xem lại");
    assert.ok(reviewBefore.candidateText.includes("新译文"), `Expected candidate text in review box: ${reviewBefore.candidateText}`);

    await session.evalJs(`document.querySelector('#phase-translation-view .pt-row[data-span-id="102"] [data-pt-sentence-action="keep"]').click()`);
    await session.waitFor(`!document.querySelector('#phase-translation-view .pt-row[data-span-id="102"] .pt-review-box')`);

    // 6) Switch to Phase 3 (assign_voices): full catalog single-voice picker, voice preview, and overwrite confirmation
    await selectStudioPhase(session, "assign_voices");
    await session.waitFor(`Boolean(document.querySelector('#phase-voices-view .pv-single-voice-box:not([hidden])'))`);
    const phase3Check = await session.evalJs(`(() => ({
      opts: Array.from(document.querySelectorAll('#phase-voices-view .pv-single-voice-select option')).map(o => ({ value: o.value, text: o.textContent })),
      rightsBadges: document.querySelectorAll('#phase-voices-view .pv-chip-rights-ok, #phase-voices-view .pv-chip-rights-warn').length,
    }))()`);
    assert.equal(phase3Check.rightsBadges, 0, "Phase 3 must not render retired commercial rights badges");
    assert.deepEqual(
      phase3Check.opts.map((o) => o.value),
      ["kokoro-zh-1", "kokoro-zh-2"],
      `Single-voice picker must expose all catalog voices: ${JSON.stringify(phase3Check.opts)}`,
    );

    // Select kokoro-zh-2, audition via Preview, then click Apply -> opens overwrite confirmation modal first (not direct mutate)
    await session.evalJs(`(() => {
      const sel = document.querySelector('#phase-voices-view .pv-single-voice-select');
      const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set;
      if (setter) setter.call(sel, "kokoro-zh-2");
      else sel.value = "kokoro-zh-2";
      sel.dispatchEvent(new Event("change", { bubbles: true }));
    })()`);
    await session.waitFor(`document.querySelector('#phase-voices-view .pv-single-voice-select')?.value === "kokoro-zh-2"`);

    await session.evalJs(`document.querySelector('#phase-voices-view [data-pv-single-action="preview"]').click()`);
    await new Promise((r) => setTimeout(r, 150));

    await session.evalJs(`document.querySelector('#phase-voices-view [data-pv-single-action="apply"]').click()`);
    await session.waitFor(`Boolean(document.getElementById("single-voice-dialog")?.open)`);
    const singleDialogInfo = await session.evalJs(`(() => ({
      desc: document.getElementById("single-voice-desc")?.textContent.trim() || "",
      targetName: document.getElementById("single-voice-target-name")?.textContent.trim() || "",
    }))()`);
    assert.ok(singleDialogInfo.desc.includes("2"), `Expected overwrite role count in dialog: ${singleDialogInfo.desc}`);
    assert.ok(singleDialogInfo.targetName.includes("Kokoro ZH 2"), `Expected Kokoro ZH 2 in dialog: ${singleDialogInfo.targetName}`);

    await session.evalJs(`document.getElementById("single-voice-confirm-btn").click()`);
    await session.waitFor(`!document.getElementById("single-voice-dialog")?.open && document.querySelector('#phase-voices-view')?.textContent?.includes("Kokoro ZH 2")`);

    // 7) Trigger primary run -> Consent dialog displays active edition -> confirm -> /consent & /run receive language=zh
    await session.evalJs(`document.getElementById("primary-action-btn").click()`);
    await session.waitFor(`Boolean(document.getElementById("consent-dialog")?.open)`);
    const consentEditionText = await session.evalJs(`document.getElementById("consent-edition")?.textContent.trim() || ""`);
    assert.ok(consentEditionText.includes("Quan thoại"), `Expected active edition in consent dialog: ${consentEditionText}`);
    assert.ok(!/Để bán|Nghe cá nhân|thương mại/i.test(consentEditionText), `Retired purpose text must not appear in consent dialog: ${consentEditionText}`);
    await session.evalJs(`document.getElementById("consent-confirm-btn").click()`);
    await session.waitFor(`!document.getElementById("consent-dialog")?.open`);
    // Wait briefly for /run POST to finish
    await new Promise((r) => setTimeout(r, 250));

    // 7b) Non-Latin target regression (ja): picker -> translated reader -> per-edition engine -> Phase 3 voices -> audio
    await selectPhaseTab(session, 0, "analyze");
    await chooseAudioVersion(session, "ja");
    await session.waitFor(
      `document.getElementById("edition-language-select")?.value === "ja"
        && document.querySelector('#reader-cards .reader-card[data-span-id="101"] .reader-card-text')?.textContent.includes("朝の空")
        && (document.getElementById("download-merged-link")?.getAttribute("href") || "").includes("language=ja")`,
      { timeoutMs: 10000, label: "Non-Latin target (ja) renders translated reader and ja-qualified download" },
    );
    const jaState = await session.evalJs(`(async () => {
      const mergedLink = document.getElementById("download-merged-link");
      const mergedHref = mergedLink?.getAttribute("href") || "";
      const resp = mergedHref ? await fetch(mergedHref, { credentials: "same-origin" }) : null;
      const bytes = resp ? (await resp.arrayBuffer()).byteLength : 0;
      return {
        modeText: document.getElementById("edition-mode-badge")?.textContent.trim() || "",
        card101: document.querySelector('#reader-cards .reader-card[data-span-id="101"] .reader-card-text')?.textContent.trim() || "",
        card102: document.querySelector('#reader-cards .reader-card[data-span-id="102"] .reader-card-text')?.textContent.trim() || "",
        textareasAtRest: document.querySelectorAll("#reader-cards textarea").length,
        mergedHref,
        mergedStatus: resp ? resp.status : 0,
        mergedContentType: resp ? (resp.headers.get("content-type") || "") : "",
        mergedDisposition: resp ? (resp.headers.get("content-disposition") || "") : "",
        mergedBytes: bytes,
        engineOpts: Array.from(document.getElementById("edition-tts-engine-select")?.options || []).map((o) => o.value),
        hasPurposeSelect: Boolean(document.getElementById("edition-purpose-select")),
        hasRightsPill: Boolean(document.getElementById("edition-rights-pill")),
        hasRightsNote: Boolean(document.getElementById("edition-rights-note")),
      };
    })()`);
    assert.notEqual(jaState.modeText, "Đọc nguyên tác", `ja must be in translate mode, got: ${jaState.modeText}`);
    assert.ok(jaState.card101.includes("朝の空"), `Expected Japanese narrator text, got: ${jaState.card101}`);
    assert.ok(jaState.card102.includes("出かけましょうか"), `Expected Japanese dialogue text, got: ${jaState.card102}`);
    assert.equal(jaState.textareasAtRest, 0, "ja reader cards must have 0 textareas at rest");
    assert.equal(jaState.mergedStatus, 200, "ja merged MP3 download must return HTTP 200");
    assert.ok(jaState.mergedContentType.toLowerCase().includes("audio/mpeg"), `Unexpected ja content-type: ${jaState.mergedContentType}`);
    assert.ok(jaState.mergedDisposition.toLowerCase().includes("attachment"), `Unexpected ja disposition: ${jaState.mergedDisposition}`);
    if (cfg.expectedJaBytes) {
      assert.equal(jaState.mergedBytes, cfg.expectedJaBytes, "ja merged MP3 byte length must match ja fixture");
    }
    assert.ok(jaState.engineOpts.includes("espeak"), `Expected espeak for ja: ${JSON.stringify(jaState.engineOpts)}`);
    assert.equal(jaState.engineOpts.includes("supertonic"), false, "Supertonic 3 must NOT be listed for ja");
    assert.equal(jaState.engineOpts.includes("vieneu"), false, "VieNeu must NOT be listed for ja");
    assert.equal(jaState.hasPurposeSelect, false);
    assert.equal(jaState.hasRightsPill, false);
    assert.equal(jaState.hasRightsNote, false);

    // Pin ja per-edition engine to espeak, inspect Phase 3 Japanese-only voices, then restore auto
    await session.evalJs(`(() => {
      const sel = document.getElementById("edition-tts-engine-select");
      sel.value = "espeak";
      sel.dispatchEvent(new Event("change", { bubbles: true }));
    })()`);
    await session.waitFor(`document.getElementById("edition-tts-engine-select")?.value === "espeak" && !document.getElementById("edition-tts-engine-select")?.disabled`);
    await selectPhaseTab(session, 2, "assign_voices");
    await session.waitFor(`document.querySelectorAll('#phase-voices-view .pv-single-voice-select option[value^="espeak_ja_"]').length >= 2`);
    const jaVoices = await session.evalJs(`Array.from(document.querySelectorAll('#phase-voices-view .pv-single-voice-select option[value]:not([value=""])')).map((o) => o.value)`);
    assert.ok(jaVoices.length >= 2 && jaVoices.every((v) => v.startsWith("espeak_ja_")), `Expected Japanese-only eSpeak voices for ja, got ${JSON.stringify(jaVoices)}`);
    await session.evalJs(`(() => {
      const sel = document.getElementById("edition-tts-engine-select");
      sel.value = "auto";
      sel.dispatchEvent(new Event("change", { bubbles: true }));
    })()`);
    await session.waitFor(`document.getElementById("edition-tts-engine-select")?.value === "auto" && !document.getElementById("edition-tts-engine-select")?.disabled`);

    // 7c) Latin target regression (fr): picker -> translated reader -> per-edition engine -> Phase 3 voices -> audio
    await selectPhaseTab(session, 0, "analyze");
    await chooseAudioVersion(session, "fr");
    await session.waitFor(
      `document.getElementById("edition-language-select")?.value === "fr"
        && document.querySelector('#reader-cards .reader-card[data-span-id="101"] .reader-card-text')?.textContent.includes("vallée paisible")
        && (document.getElementById("download-merged-link")?.getAttribute("href") || "").includes("language=fr")`,
      { timeoutMs: 10000, label: "Latin target (fr) renders translated reader and fr-qualified download" },
    );
    const frState = await session.evalJs(`(async () => {
      const mergedLink = document.getElementById("download-merged-link");
      const mergedHref = mergedLink?.getAttribute("href") || "";
      const resp = mergedHref ? await fetch(mergedHref, { credentials: "same-origin" }) : null;
      const bytes = resp ? (await resp.arrayBuffer()).byteLength : 0;
      return {
        modeText: document.getElementById("edition-mode-badge")?.textContent.trim() || "",
        card101: document.querySelector('#reader-cards .reader-card[data-span-id="101"] .reader-card-text')?.textContent.trim() || "",
        card102: document.querySelector('#reader-cards .reader-card[data-span-id="102"] .reader-card-text')?.textContent.trim() || "",
        textareasAtRest: document.querySelectorAll("#reader-cards textarea").length,
        mergedHref,
        mergedStatus: resp ? resp.status : 0,
        mergedContentType: resp ? (resp.headers.get("content-type") || "") : "",
        mergedDisposition: resp ? (resp.headers.get("content-disposition") || "") : "",
        mergedBytes: bytes,
        engineOpts: Array.from(document.getElementById("edition-tts-engine-select")?.options || []).map((o) => o.value),
        hasPurposeSelect: Boolean(document.getElementById("edition-purpose-select")),
        hasRightsPill: Boolean(document.getElementById("edition-rights-pill")),
        hasRightsNote: Boolean(document.getElementById("edition-rights-note")),
      };
    })()`);
    assert.notEqual(frState.modeText, "Đọc nguyên tác", `fr must be in translate mode, got: ${frState.modeText}`);
    assert.ok(frState.card101.includes("vallée paisible"), `Expected accented French narrator text, got: ${frState.card101}`);
    assert.ok(frState.card102.includes("Devons-nous partir"), `Expected French dialogue text, got: ${frState.card102}`);
    assert.equal(frState.textareasAtRest, 0, "fr reader cards must have 0 textareas at rest");
    assert.equal(frState.mergedStatus, 200, "fr merged MP3 download must return HTTP 200");
    assert.ok(frState.mergedContentType.toLowerCase().includes("audio/mpeg"), `Unexpected fr content-type: ${frState.mergedContentType}`);
    assert.ok(frState.mergedDisposition.toLowerCase().includes("attachment"), `Unexpected fr disposition: ${frState.mergedDisposition}`);
    if (cfg.expectedFrBytes) {
      assert.equal(frState.mergedBytes, cfg.expectedFrBytes, "fr merged MP3 byte length must match fr fixture");
    }
    assert.ok(frState.engineOpts.includes("espeak"), `Expected espeak for fr: ${JSON.stringify(frState.engineOpts)}`);
    assert.equal(frState.engineOpts.includes("supertonic"), false, "Supertonic 3 must NOT be listed for fr");
    assert.equal(frState.engineOpts.includes("vieneu"), false, "VieNeu must NOT be listed for fr");
    assert.equal(frState.hasPurposeSelect, false);
    assert.equal(frState.hasRightsPill, false);
    assert.equal(frState.hasRightsNote, false);

    // Pin fr per-edition engine to espeak, inspect Phase 3 French-only voices, then restore auto
    await session.evalJs(`(() => {
      const sel = document.getElementById("edition-tts-engine-select");
      sel.value = "espeak";
      sel.dispatchEvent(new Event("change", { bubbles: true }));
    })()`);
    await session.waitFor(`document.getElementById("edition-tts-engine-select")?.value === "espeak" && !document.getElementById("edition-tts-engine-select")?.disabled`);
    await selectPhaseTab(session, 2, "assign_voices");
    await session.waitFor(`document.querySelectorAll('#phase-voices-view .pv-single-voice-select option[value^="espeak_fr_"]').length >= 2`);
    const frVoices = await session.evalJs(`Array.from(document.querySelectorAll('#phase-voices-view .pv-single-voice-select option[value]:not([value=""])')).map((o) => o.value)`);
    assert.ok(frVoices.length >= 2 && frVoices.every((v) => v.startsWith("espeak_fr_")), `Expected French-only eSpeak voices for fr, got ${JSON.stringify(frVoices)}`);
    await session.evalJs(`(() => {
      const sel = document.getElementById("edition-tts-engine-select");
      sel.value = "auto";
      sel.dispatchEvent(new Event("change", { bubbles: true }));
    })()`);
    await session.waitFor(`document.getElementById("edition-tts-engine-select")?.value === "auto" && !document.getElementById("edition-tts-engine-select")?.disabled`);

    // 8) Switch back to 'en' edition -> verify Supertonic 3 per-edition override + en MP3 intact & 0 en/ja/fr AI calls & no rights UI
    await chooseAudioVersion(session, "en");
    await session.waitFor(`document.getElementById("edition-language-select")?.value === "en" && document.getElementById("download-merged-link")?.getAttribute("href")?.includes("language=en")`);

    await session.evalJs(`(() => {
      const engSel = document.getElementById("edition-tts-engine-select");
      engSel.value = "supertonic";
      engSel.dispatchEvent(new Event("change", { bubbles: true }));
    })()`);
    await session.waitFor(`document.getElementById("edition-tts-engine-select")?.value === "supertonic" && !document.getElementById("edition-tts-engine-select")?.disabled`);
    const enSupertonicState = await session.evalJs(`(() => ({
      mergedHidden: Boolean(document.getElementById("download-merged-link")?.hidden),
      mergedHref: document.getElementById("download-merged-link")?.getAttribute("href") || "",
      hasPurposeSelect: Boolean(document.getElementById("edition-purpose-select")),
      hasRightsPill: Boolean(document.getElementById("edition-rights-pill")),
      hasRightsNote: Boolean(document.getElementById("edition-rights-note")),
    }))()`);
    assert.equal(enSupertonicState.mergedHidden, false, "English merged download must stay visible after switching engine override");
    assert.ok(enSupertonicState.mergedHref.includes("language=en"));
    assert.equal(enSupertonicState.hasPurposeSelect, false);
    assert.equal(enSupertonicState.hasRightsPill, false);
    assert.equal(enSupertonicState.hasRightsNote, false);

    // 9) Responsive compact phone header check (390x844) + EN UI locale switch
    await session.setViewport({ width: 390, height: 844, deviceScaleFactor: 1, mobile: true });
    await new Promise((r) => setTimeout(r, 120));
    const phoneMetrics = await session.evalJs(`(() => ({
      overflow: document.documentElement.scrollWidth - window.innerWidth,
      barHeight: document.getElementById("edition-bar")?.getBoundingClientRect().height || 0,
      sourceControlsHidden: Boolean(document.getElementById("edition-source-controls")?.hidden),
      hasPurposeSelect: Boolean(document.getElementById("edition-purpose-select")),
      hasRightsPill: Boolean(document.getElementById("edition-rights-pill")),
      hasRightsNote: Boolean(document.getElementById("edition-rights-note")),
    }))()`);
    assert.ok(phoneMetrics.overflow <= 1, `Phone viewport must have zero horizontal overflow, got ${phoneMetrics.overflow}px`);
    assert.ok(phoneMetrics.barHeight > 0 && phoneMetrics.barHeight <= 210, `Edition bar should stay compact on phone, got ${phoneMetrics.barHeight}px`);
    assert.equal(phoneMetrics.sourceControlsHidden, true, "Confirmed source controls must stay collapsed on phone");
    assert.equal(phoneMetrics.hasPurposeSelect, false, "Retired purpose selector must not appear on phone");
    assert.equal(phoneMetrics.hasRightsPill, false, "Retired rights pill must not appear on phone");
    assert.equal(phoneMetrics.hasRightsNote, false, "Retired rights note must not appear on phone");

    await session.evalJs(`window.StudioI18n.setLocale("en", { persist: false })`);
    await new Promise((r) => setTimeout(r, 120));
    const enLocaleCheck = await session.evalJs(`(() => ({
      modeText: document.getElementById("edition-mode-badge")?.textContent.trim() || "",
      hasPurposeSelect: Boolean(document.getElementById("edition-purpose-select")),
      hasRightsPill: Boolean(document.getElementById("edition-rights-pill")),
      toggleText: document.getElementById("edition-source-edit-toggle")?.textContent.trim() || "",
      mergedText: document.getElementById("download-merged-link")?.textContent.trim() || "",
    }))()`);
    assert.equal(enLocaleCheck.modeText, "Read original");
    assert.equal(enLocaleCheck.hasPurposeSelect, false);
    assert.equal(enLocaleCheck.hasRightsPill, false);
    assert.equal(enLocaleCheck.toggleText, "Change");
    assert.ok(enLocaleCheck.mergedText.includes("English (US)"), `Expected EN merged download label: ${enLocaleCheck.mergedText}`);

    // Final CSP & console error checks
    session.assertNoErrors("multilingual-workflow");
    console.log("MULTILINGUAL_WORKFLOW_E2E_OK");
    },
  );
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
