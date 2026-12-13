"""Focused non-browser presentation & i18n unit tests for the 14 canonical editions."""

from __future__ import annotations

from dataclasses import dataclass, field
from html.parser import HTMLParser
import json

from _frontend_esm_support import run_frontend_esm
from story_audiobook.projects.editions import (
    CANONICAL_EDITION_LANGUAGES,
    preferred_engines_for_language,
)
from story_audiobook.web.i18n import language_label
from test_studio_i18n_core import (
    _StaticI18nHtmlAuditParser,  # pyright: ignore[reportPrivateUsage]
)

CANONICAL_14 = list(CANONICAL_EDITION_LANGUAGES)
NEW_11 = CANONICAL_14[3:]


def _empty_els() -> list[_HtmlEl]:
    return []


@dataclass
class _HtmlEl:
    tag: str
    attrs: dict[str, str | None]
    classes: set[str]
    text: str = ""
    children: list[_HtmlEl] = field(default_factory=_empty_els)


class _HtmlParser(HTMLParser):
    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.elements: list[_HtmlEl] = []
        self._stack: list[_HtmlEl] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        attr_map = dict(attrs)
        el = _HtmlEl(tag=tag, attrs=attr_map, classes=set((attr_map.get("class") or "").split()))
        if self._stack:
            self._stack[-1].children.append(el)
        self.elements.append(el)
        self._stack.append(el)

    def handle_endtag(self, tag: str) -> None:
        for idx in range(len(self._stack) - 1, -1, -1):
            if self._stack[idx].tag == tag:
                del self._stack[idx:]
                break

    def handle_data(self, data: str) -> None:
        for el in self._stack:
            el.text += data

    def by_id(self, el_id: str) -> _HtmlEl | None:
        return next((el for el in self.elements if el.attrs.get("id") == el_id), None)

    def by_class(self, class_name: str) -> list[_HtmlEl]:
        return [el for el in self.elements if class_name in el.classes]

    def by_tag(self, tag: str) -> list[_HtmlEl]:
        return [el for el in self.elements if el.tag == tag]


def _parse_html(html: str) -> _HtmlParser:
    parser = _HtmlParser()
    parser.feed(html)
    return parser


def _select_options(parsed: _HtmlParser, select_id: str) -> list[tuple[str, str, bool]]:
    sel = parsed.by_id(select_id)
    assert sel is not None, f"Missing select #{select_id}"
    return [
        (opt.attrs.get("value") or "", " ".join(opt.text.split()), "data-i18n" in opt.attrs)
        for opt in sel.children
        if opt.tag == "option"
    ]


def test_canonical_14_edition_languages_and_display_names() -> None:
    expected_vi = {
        code: ("Tiếng Anh (Mỹ)" if code == "en" else "Quan thoại (Giản thể)" if code == "zh" else language_label(code, locale="vi"))
        for code in CANONICAL_14
    }
    expected_en = {
        code: ("English (US)" if code == "en" else "Mandarin (Simplified)" if code == "zh" else language_label(code, locale="en"))
        for code in CANONICAL_14
    }
    expected_engines = {
        code: list(preferred_engines_for_language(code))
        for code in (*CANONICAL_14, "ar")
    }
    contract = {
        "canonical14": CANONICAL_14,
        "vi": expected_vi,
        "en": expected_en,
        "engines": expected_engines,
    }

    harness = r"""
import assert from "node:assert/strict";
import { createI18n } from "./frontend/src/i18n/index.jsx";
import {
  BASE_LANGUAGE_KEYS,
  CANONICAL_EDITION_LANGUAGES,
  EDITION_LANGUAGE_KEYS,
  SOURCE_PRESET_CODES,
  defaultTtsEnginesForLanguage,
  formatCompareLanguageLabel,
  formatEditionLanguageLabel,
  formatSourceLanguageLabel,
  normalizePrimaryLanguage,
} from "./frontend/src/i18n/languages.js";

const { canonical14, vi: expectedVi, en: expectedEn, engines } = JSON.parse(__TEST_ARGS__[0]);

assert.deepEqual([...CANONICAL_EDITION_LANGUAGES], canonical14);
assert.deepEqual([...SOURCE_PRESET_CODES], canonical14);
for (const code of canonical14) {
  if (code !== "en" && code !== "zh") {
    assert.equal(EDITION_LANGUAGE_KEYS[code], BASE_LANGUAGE_KEYS[code]);
  }
}

const i18n = createI18n({ window: null, document: null, storage: null, prepaint: false, exposeGlobal: false });
assert.deepEqual(i18n.getConflicts(), []);

for (const [loc, expectedMap, oppositeMap] of [
  ["vi", expectedVi, expectedEn],
  ["en", expectedEn, expectedVi],
]) {
  i18n.setLocale(loc, { persist: false });
  for (const code of canonical14) {
    assert.equal(
      formatEditionLanguageLabel(code, { fallback: oppositeMap[code], t: i18n.t, locale: loc }),
      expectedMap[code],
    );
    assert.equal(formatEditionLanguageLabel(code, { locale: loc }), expectedMap[code]);
  }
}

i18n.setLocale("vi", { persist: false });
assert.equal(formatSourceLanguageLabel("en-GB", { t: i18n.t, locale: "vi" }), "Tiếng Anh (en-GB)");
assert.equal(formatSourceLanguageLabel("pt-BR", { t: i18n.t, locale: "vi" }), "Tiếng Bồ Đào Nha (pt-BR)");
assert.equal(formatSourceLanguageLabel("cmn", { t: i18n.t, locale: "vi" }), "Tiếng Trung");
assert.equal(formatSourceLanguageLabel("ar", { fallback: "Arabic", t: i18n.t, locale: "vi" }), "Tiếng Ả Rập");
assert.equal(formatSourceLanguageLabel("unknown", { t: i18n.t, locale: "vi" }), "Chưa rõ");
assert.equal(formatCompareLanguageLabel("ko", { t: i18n.t, locale: "vi" }), "Tiếng Hàn");

i18n.setLocale("en", { persist: false });
assert.equal(formatSourceLanguageLabel("en-GB", { t: i18n.t, locale: "en" }), "English (en-GB)");
assert.equal(formatSourceLanguageLabel("pt-BR", { t: i18n.t, locale: "en" }), "Portuguese (pt-BR)");
assert.equal(formatSourceLanguageLabel("ar", { fallback: "Tiếng Ả Rập", t: i18n.t, locale: "en" }), "Arabic");
assert.equal(formatSourceLanguageLabel("und", { t: i18n.t, locale: "en" }), "Unknown");
assert.equal(formatCompareLanguageLabel("fr", { t: i18n.t, locale: "en" }), "French");

assert.equal(normalizePrimaryLanguage("jpn"), "ja");
assert.equal(normalizePrimaryLanguage("kor"), "ko");
assert.equal(normalizePrimaryLanguage("zh_CN"), "zh");

for (const [code, expectedList] of Object.entries(engines)) {
  assert.deepEqual(defaultTtsEnginesForLanguage(code), expectedList);
}

i18n.dispose();
console.log("LANGUAGES_HELPER_OK");
"""
    proc = run_frontend_esm(harness, json.dumps(contract, ensure_ascii=False), loader="js")
    assert "LANGUAGES_HELPER_OK" in proc.stdout


def test_edition_bar_all_11_new_selections_server_authority_and_fallbacks() -> None:
    harness = r"""
import assert from "node:assert/strict";
import { createI18n } from "./frontend/src/i18n/index.jsx";
import { DEFAULT_EDITION_LANGUAGE_OPTIONS } from "./frontend/src/features/studio/presentation/store.js";
import { deriveEditionBarViewModel } from "./frontend/src/features/studio/presentation/viewModels.js";
import { SOURCE_BCP47_RE } from "./frontend/src/features/studio/constants.js";
import { buildRoleViewModel, resolveEditionEngineChoices, voicesMatchesDetail } from "./frontend/src/features/voices/voicesModel.js";
import { describeTrackPresentation, resolvedEditionLanguageLabel } from "./frontend/src/features/player/playerModel.js";
import { createI18nHelpers } from "./frontend/src/features/reader/i18n.js";

const canonical14 = JSON.parse(__TEST_ARGS__[0]);
const new11 = JSON.parse(__TEST_ARGS__[1]);

assert.deepEqual(DEFAULT_EDITION_LANGUAGE_OPTIONS.map((o) => o.value), canonical14);
assert.ok(DEFAULT_EDITION_LANGUAGE_OPTIONS.every((o) => o.isStaticDefault === true));

const i18n = createI18n({ window: null, document: null, storage: null, prepaint: false, exposeGlobal: false });
const readerI18n = createI18nHelpers({ i18n });
const helpers = { t: i18n.t, uiLocale: () => i18n.locale };
const isValidSourceBcp47 = (raw) => {
  const s = String(raw || "").trim();
  return Boolean(s) && !["other", "unknown", "und"].includes(s.toLowerCase()) && SOURCE_BCP47_RE.test(s);
};
const derive = (edition, { id = "p1", vol = 1, ...extra } = {}) =>
  deriveEditionBarViewModel(
    { detail: { id, selected_volume_id: vol, edition: { language: edition.language } }, edition, isValidSourceBcp47, ...extra },
    helpers,
  );

// 1) Persisted audio_languages determine saved options; available_languages is the add catalog.
i18n.setLocale("en", { persist: false });
const serverAuthVm = derive({
  language: "ko",
  source_language: "vi",
  source_confirmed: true,
  audio_languages: ["vi", "ko", "fr"],
  available_languages: [
    { code: "vi", label: "Tiếng Việt" },
    { code: "ko", label: "Tiếng Hàn" },
    { code: "fr", label: "Tiếng Pháp" },
  ],
});
assert.deepEqual(serverAuthVm.languageOptions.map((o) => [o.value, o.label]), [
  ["vi", "Vietnamese · Original"],
  ["ko", "Korean · Translated"],
  ["fr", "French · Translated"],
]);

// 2) Older details retain only their selected version; add-language falls back to all 14 supported languages.
for (const loc of ["vi", "en"]) {
  i18n.setLocale(loc, { persist: false });
  const fbVm = derive({ language: "th", source_language: "vi", source_confirmed: true });
  assert.deepEqual(fbVm.languageOptions.map((o) => o.value), ["th"]);
  assert.deepEqual(fbVm.addLanguage.options.map((o) => o.value), canonical14);
  for (const opt of fbVm.addLanguage.options) {
    assert.notEqual(opt.label, opt.value);
    if (loc === "en") assert.ok(!opt.label.includes("Tiếng") && !opt.label.includes("Quan thoại"));
  }
}

// 3) Every new target across picker, mode badge, voices, player, and reader compare label.
for (const code of new11) {
  for (const loc of ["vi", "en"]) {
    i18n.setLocale(loc, { persist: false });
    const edition = { language: code, source_language: "vi", source_confirmed: true, available_languages: canonical14.map((c) => ({ code: c })) };
    const detail = { id: "p1", edition };
    const vm = derive(edition);
    assert.equal(vm.languageValue, code);
    const label = vm.languageOptions.find((o) => o.value === code)?.languageLabel;
    assert.ok(label);

    if (loc === "vi") {
      assert.equal(vm.modeBadge.text, `Dịch sang ${label}`);
      assert.equal(vm.modeBadge.title, `Dịch nội dung sang ${label} cho bản sách nói này.`);
      assert.ok(!vm.modeBadge.title.includes("Quan thoại"));
    } else {
      assert.equal(vm.modeBadge.text, `Translate to ${label}`);
      assert.equal(vm.modeBadge.title, `Translates content to ${label} for this audiobook edition.`);
      assert.ok(!vm.modeBadge.text.includes("Tiếng") && !vm.modeBadge.title.includes("Tiếng"));
    }

    assert.deepEqual(resolveEditionEngineChoices(detail).map((e) => e.id), ["espeak", "omnivoice"]);
    assert.equal(voicesMatchesDetail({ project_id: "p1", language: code }, detail), true);

    const track = { kind: "chapter", audioUrl: "/api/projects/p1/chapters/1/audio", title: "Ch 1", editionLanguage: code, editionLanguageLabel: code };
    assert.equal(resolvedEditionLanguageLabel(track, i18n.t), label);
    assert.equal(describeTrackPresentation(track, i18n.t).titleSr, `Ch 1 · ${label}`);
    assert.equal(readerI18n.formatCompareLanguageLabel(code), label);
  }
}

// 4) Independent source/target: unknown never defaults to English, ja->fr vs ja->ja original, mixed volumes, custom BCP47.
for (const loc of ["vi", "en"]) {
  i18n.setLocale(loc, { persist: false });
  const unknownVm = derive(
    { language: "fr", source_language: "", source_confirmed: false, source_confirmation_required: true, available_languages: canonical14 },
    { id: "proj-u1" },
  );
  assert.equal(unknownVm.sourceBar.selectValue, "");
  assert.equal(unknownVm.sourceBar.controlsHidden, false);
  assert.equal(unknownVm.sourceBar.confirmDisabled, true);
  assert.ok(unknownVm.sourceBar.className.includes("is-unconfirmed"));

  const switchedVm = derive(
    { language: "ko", source_language: "", source_confirmed: false, source_confirmation_required: true, available_languages: canonical14 },
    { id: "proj-u2", prevSourceBar: { ...unknownVm.sourceBar, selectValue: "en" }, draftSelectValue: "en" },
  );
  assert.equal(switchedVm.sourceBar.selectValue, "");

  const jaFrVm = derive({ language: "fr", source_language: "ja", source_confirmed: true, mode: "translation", available_languages: canonical14 });
  assert.equal(jaFrVm.languageValue, "fr");
  assert.equal(jaFrVm.sourceBar.selectValue, "ja");
  assert.equal(jaFrVm.sourceBar.controlsHidden, true);
  assert.equal(jaFrVm.sourceBar.statusText, loc === "vi" ? "Ngôn ngữ gốc của tập: Tiếng Nhật" : "Volume source language: Japanese");
  assert.equal(jaFrVm.modeBadge.text, loc === "vi" ? "Dịch sang Tiếng Pháp" : "Translate to French");

  const jaOrigVm = derive(
    { language: "ja", source_language: "ja", source_confirmed: true, mode: "original", available_languages: canonical14 },
    { isOriginalReadingEdition: (ed) => ed.mode === "original" },
  );
  assert.equal(jaOrigVm.modeBadge.text, loc === "vi" ? "Đọc nguyên tác" : "Read original");

  const mixedConfirmed = derive(
    { language: "es", source_language: "", source_confirmed: true, source_confirmation_required: false, mixed_source_languages: true, mode: "translation", available_languages: canonical14 },
    { vol: null },
  );
  assert.ok(mixedConfirmed.sourceBar.className.includes("is-confirmed") && mixedConfirmed.sourceBar.controlsHidden && mixedConfirmed.sourceBar.selectValue === "");
  assert.equal(
    mixedConfirmed.sourceBar.statusText,
    loc === "vi" ? "Ngôn ngữ gốc: Nhiều ngôn ngữ theo từng tập" : "Source language: Multiple languages across volumes",
  );

  const mixedUnconfirmed = derive(
    { language: "es", source_language: "", source_confirmed: false, source_confirmation_required: true, mixed_source_languages: true, mode: "translation", available_languages: canonical14 },
    { vol: null },
  );
  assert.ok(mixedUnconfirmed.sourceBar.className.includes("is-unconfirmed") && !mixedUnconfirmed.sourceBar.controlsHidden && mixedUnconfirmed.sourceBar.selectValue === "");

  const roleVm = buildRoleViewModel(
    { role: "narrator", label: "Narrator", assigned: true, model_matches: true, valid_in_catalog: true, voice_id: "espeak:ko", voice_label: "Korean" },
    { id: "p1", edition: { language: "ko" } },
    { engine: "espeak", can_edit: true, tts_ready: true, catalog_loaded: true },
    { expandedRole: "narrator", previewRole: "narrator", previewStatus: "loading", roleErrors: new Map() },
    true,
    i18n.t,
  );
  assert.ok(roleVm.noteText.length > 0 && !roleVm.noteText.toLowerCase().includes("tiếng việt") && !roleVm.noteText.toLowerCase().includes("vietnamese"));
}

i18n.setLocale("en", { persist: false });
const customVm = derive(
  { language: "ja", source_language: "en-GB", source_confirmed: true, available_languages: canonical14 },
  { editionSourceEditorOpen: true },
);
assert.equal(customVm.sourceBar.selectValue, "other");
assert.equal(customVm.sourceBar.customInputHidden, false);
assert.equal(customVm.sourceBar.customInputValue, "en-GB");
assert.ok(customVm.sourceBar.statusText.includes("English (en-GB)"));

const invalidOther = derive(
  { language: "ja", source_language: "unknown", source_confirmed: false },
  { draftSelectValue: "other", draftCustomValue: "other" },
);
assert.equal(invalidOther.sourceBar.confirmDisabled, true);

i18n.dispose();
console.log("EDITION_BAR_AND_MODELS_OK");
"""
    proc = run_frontend_esm(harness, json.dumps(CANONICAL_14), json.dumps(NEW_11), loader="js")
    assert "EDITION_BAR_AND_MODELS_OK" in proc.stdout


def test_editions_module_engine_choices_and_original_mode_behavior() -> None:
    harness = r"""
import assert from "node:assert/strict";
import { createI18n } from "./frontend/src/i18n/index.jsx";
import { createEditionsModule } from "./frontend/src/features/studio/editions.js";

const i18n = createI18n({ window: null, document: null, storage: null, prepaint: false, exposeGlobal: false });
const mod = createEditionsModule({
  state: { projectDetail: null, editionBusy: false, busyUpload: false },
  els: {},
  actions: {
    normalizeTtsEngine: (v) => String(v || "").trim().toLowerCase(),
    getTtsEngineLabel: (id) => id.toUpperCase(),
  },
  core: {
    t: (src, params) => i18n.t(src, params),
    uiLocale: () => i18n.locale,
    describeScope: () => "Vol 1",
  },
  notify: () => {},
  workspacePresentation: null,
});

// Server-authoritative tts_engine_choices filters incompatible engines and keeps overrides.
assert.deepEqual(
  mod.resolveEditionEngineChoices({
    language: "ja",
    tts_engine_choices: [
      { id: "vieneu", compatible: false },
      { id: "espeak", compatible: true, configured: true },
    ],
    tts_engine_override: "omnivoice",
  }).map((c) => c.id),
  ["espeak", "omnivoice"],
);
// Fallback uses defaultTtsEnginesForLanguage when server choices are absent.
assert.deepEqual(mod.resolveEditionEngineChoices({ language: "fr" }).map((c) => c.id), ["espeak", "omnivoice"]);

assert.equal(mod.isOriginalReadingEdition({ language: "ja", source_language: "ja", source_confirmed: true }), true);
assert.equal(mod.isOriginalReadingEdition({ language: "fr", source_language: "ja", source_confirmed: true }), false);
assert.equal(mod.buildVolumeQuery(2, "ko"), "?volume_id=2&language=ko");

i18n.setLocale("vi", { persist: false });
const prevVi = mod.resolvePreviousExportDescriptor({
  id: "p1",
  selected_volume_id: null,
  edition: { language: "fr", previous_export: { url: "/api/projects/p1/audio/previous?language=fr", language: "fr" } },
});
assert.equal(prevVi.languageLabel, "Tiếng Pháp");
i18n.setLocale("en", { persist: false });
const prevEn = mod.resolvePreviousExportDescriptor({
  id: "p1",
  selected_volume_id: null,
  edition: { language: "fr", previous_export: { url: "/api/projects/p1/audio/previous?language=fr", language: "fr" } },
});
assert.equal(prevEn.languageLabel, "French");

i18n.dispose();
console.log("EDITIONS_MODULE_OK");
"""
    proc = run_frontend_esm(harness, loader="js")
    assert "EDITIONS_MODULE_OK" in proc.stdout


def test_original_audio_progress_skips_translation_and_starts_at_analysis() -> None:
    harness = r"""
import assert from 'node:assert/strict';
import { derivePhaseTabsViewModel } from './frontend/src/features/studio/presentation/viewModels.js';
import { createPhasesModule } from './frontend/src/features/studio/phases.js';
import { createOutputModule } from './frontend/src/features/studio/output.js';
import { PHASE_ORDER, createLocalizedLabels } from './frontend/src/features/studio/constants.js';
const t = (s) => s;
const ctx = {
  state: { selectedPhaseId: 'analyze' }, els: {}, labels: createLocalizedLabels(t),
  core: { t, isPhaseAutoEnabled: () => true },
  actions: { getDetailEdition: (d) => d.edition, jobAppliesToDetailScope: () => false },
};
const original = {
  supports_pipeline: true, edition: { mode: 'original', source_confirmed: true },
  phases: PHASE_ORDER.map((id, i) => ({ id, index: i + 1, state: id === 'translate' ? 'done' : 'pending', skipped: id === 'translate' })),
};
const tabs = (detail) => derivePhaseTabsViewModel({detail}).tabs.map((t) => t.value);
assert.deepEqual(tabs(original), ['analyze', 'assign_voices', 'synthesize_audio', 'merge_export']);
assert.deepEqual(tabs({edition:{mode:'translation'}}), PHASE_ORDER);
const phases = createPhasesModule(ctx);
assert.equal(phases.pickInitialPhaseId(original), 'analyze');
const output = createOutputModule(ctx);
assert.equal(output.resolvePrimaryOutputAction(original).label, 'Bắt đầu');
original.phases[0].state = 'done';
assert.equal(phases.pickInitialPhaseId(original), 'assign_voices');
assert.equal(output.resolvePrimaryOutputAction(original).targetPhase.id, 'assign_voices');
console.log('ORIGINAL_AUDIO_PHASES_OK');
"""
    assert "ORIGINAL_AUDIO_PHASES_OK" in run_frontend_esm(harness, loader="js").stdout


def test_settings_compact_espeak_guidance_and_voice_send_paths() -> None:
    harness = r"""
import assert from "node:assert/strict";
import { createI18n } from "./frontend/src/i18n/index.jsx";
import { createSettingsModule } from "./frontend/src/features/settings/settings.js";
import { createTtsInstallModule } from "./frontend/src/features/settings/ttsInstall.js";
import { createVoiceCatalogModule } from "./frontend/src/features/voices/voiceCatalog.js";
import { createVoiceDialogsModule } from "./frontend/src/features/voices/voiceDialogs.js";
import { createSettingsPresentationModel } from "./frontend/src/features/settings/presentation/index.js";
import { formatEditionLanguageLabel } from "./frontend/src/i18n/languages.js";

export default async function main() {
  const i18n = createI18n({ window: null, document: null, storage: null, prepaint: false, exposeGlobal: false });
  const noop = () => {};
  const core = {
    t: (src, params) => i18n.t(src, params),
    uiLocale: () => i18n.locale,
    uiNumber: (val, opts) => i18n.number(val, opts),
    getWin: () => null,
    getDoc: () => null,
    batchApi: () => null,
    safeFocus: noop,
  };
  const normEng = (v) => String(v || "").trim().toLowerCase();

  // 1) Compact eSpeak (multilingual CPU) and Supertonic (English-only CPU) fallback guidance in VI & EN.
  const settingsMod = createSettingsModule({ state: { settingsData: null }, els: {}, actions: { normalizeTtsEngine: normEng }, core, notify: noop });
  i18n.setLocale("vi", { persist: false });
  assert.ok(settingsMod.resolveTtsEngineGuidance(null, "espeak").includes("đa ngôn ngữ") && !settingsMod.resolveTtsEngineGuidance(null, "espeak").includes("Quan thoại"));
  assert.ok(settingsMod.resolveTtsEngineGuidance(null, "supertonic").includes("chỉ cho tiếng Anh") && !settingsMod.resolveTtsEngineGuidance(null, "supertonic").includes("Quan thoại"));
  i18n.setLocale("en", { persist: false });
  assert.ok(settingsMod.resolveTtsEngineGuidance(null, "espeak").toLowerCase().includes("multilingual") && !settingsMod.resolveTtsEngineGuidance(null, "espeak").toLowerCase().includes("mandarin"));
  assert.ok(settingsMod.resolveTtsEngineGuidance(null, "supertonic").toLowerCase().includes("english only") && !settingsMod.resolveTtsEngineGuidance(null, "supertonic").toLowerCase().includes("mandarin"));

  // 2) Post-install catalog refresh sends scoped edition language.
  const apiCalls = [];
  const ttsInstallMod = createTtsInstallModule({
    state: { disposed: false, projectDetail: { id: "proj-1", edition: { language: "ko" } }, voicesData: null, ttsInstallByEngine: {}, ttsInstallSeq: {}, ttsInstallPollErrors: {}, ttsInstallMutationEpoch: 0 },
    els: {},
    actions: {
      getEditionLanguage: (detail) => detail?.edition?.language || "",
      isViewingScope: () => true,
      apiRequest: async (url, init) => { apiCalls.push({ url, body: JSON.parse(init.body) }); return { voices: { engine: "espeak", language: "ko", catalog_voices: [] } }; },
      renderVoices: noop, loadVoices: async () => {}, loadProject: async () => {},
      syncVoiceDialogInstallAvailability: noop, renderVoiceDialogTtsInstall: noop,
      isMultiVolumeProject: () => false, isOmniBatchBusy: () => false,
      closeDrawers: noop, openSettingsPage: noop, cancelPendingVoiceDialogClose: noop, syncPhaseWorkspaces: noop,
    },
    core, lifecycle: {}, notify: noop, settingsPresentation: createSettingsPresentationModel(),
  });
  await ttsInstallMod.refreshCurrentVoiceCatalogAfterInstall("proj-1", "espeak");
  assert.deepEqual(apiCalls, [{ url: "/api/projects/proj-1/voices/catalog/refresh", body: { expected_run_number: 1, volume_id: null, language: "ko" } }]);

  // 3) Settings voice catalog localizes language badges live and sends voice language on preview POST.
  const previewPosts = [];
  const voicePres = createSettingsPresentationModel();
  const voiceCatalogMod = createVoiceCatalogModule({
    services: {},
    state: {
      disposed: false, settingsPageVisible: true, settingsTab: "tts", settingsTtsEngine: "espeak",
      settingsVoiceCatalog: {}, settingsVoiceSelectedByEngine: {},
      settingsVoicePreview: { status: "idle", engine: "", voiceId: "", voiceLabel: "", audioUrl: "", source: "", error: null, reqSeq: 0, abort: null, audioEl: null, audioHandlers: null },
      ttsInstallByEngine: {}, projectDetail: null, voicesData: null,
    },
    els: {},
    actions: {
      normalizeTtsEngine: normEng, isSettingsPageVisible: () => true, resolveActiveVoiceEngine: () => "espeak",
      renderSettingsOmniVoiceDetail: noop,
      apiRequest: async (url, init) => { previewPosts.push({ url, body: JSON.parse(init.body) }); return { audio_url: "/api/tts/voices/preview/sample.wav", source: "live" }; },
    },
    core, lifecycle: {}, notify: noop, settingsPresentation: voicePres,
  });

  i18n.setLocale("vi", { persist: false });
  voiceCatalogMod.applyVoiceCatalogPayload("espeak", {
    engine: "espeak",
    voices: [
      { id: "espeak:ko", label: "Korean (default)", language: "ko" },
      { id: "espeak:th", label: "Thai (default)", language: "th" },
    ],
  });
  assert.deepEqual(voicePres.getSnapshot().voiceLibrary.voices.map((v) => v.languageLabel), ["Tiếng Hàn", "Tiếng Thái"]);
  i18n.setLocale("en", { persist: false });
  voiceCatalogMod.renderSettingsVoiceLibrary();
  assert.deepEqual(voicePres.getSnapshot().voiceLibrary.voices.map((v) => v.languageLabel), ["Korean", "Thai"]);

  await voiceCatalogMod.handleSettingsVoicePreviewClick();
  assert.deepEqual(previewPosts, [{ url: "/api/tts/voices/preview", body: { engine: "espeak", voice_id: "espeak:ko", language: "ko" } }]);

  // 4) Single-voice dialog re-localizes open target metadata/alerts from VI -> EN.
  const dialogPres = createSettingsPresentationModel();
  const payload = { voiceId: "espeak:fr", voiceLabel: "French (default)", language: "fr", assignedCount: 2 };
  const dialogMod = createVoiceDialogsModule({
    state: { pendingSingleVoice: payload, singleVoiceBusy: false, singleVoiceClosing: false },
    els: { singleVoiceDialog: { open: true } },
    actions: { getEditionLanguageLabel: (code) => formatEditionLanguageLabel(code, { t: i18n.t, locale: i18n.locale }) },
    core, lifecycle: {}, notify: noop, settingsPresentation: dialogPres,
  });
  i18n.setLocale("vi", { persist: false });
  dialogMod.renderSingleVoiceDialogContent(payload);
  const viSingle = dialogPres.getSnapshot().singleVoiceDialog;
  assert.ok(viSingle.targetName === "French (default)" && viSingle.targetMeta.includes("Tiếng Pháp") && viSingle.desc.includes("2 vai"));

  i18n.setLocale("en", { persist: false });
  dialogMod.renderSingleVoiceDialogContent(payload);
  const enSingle = dialogPres.getSnapshot().singleVoiceDialog;
  assert.ok(enSingle.targetName === "French (default)" && enSingle.targetMeta.includes("French") && !enSingle.targetMeta.includes("Tiếng Pháp") && !enSingle.desc.includes("vai"));

  i18n.dispose();
  console.log("SETTINGS_AND_VOICE_PATHS_OK");
}
"""
    proc = run_frontend_esm(harness, loader="js")
    assert "SETTINGS_AND_VOICE_PATHS_OK" in proc.stdout


def test_studio_shell_ssr_multilingual_controls_and_catalog_integrity() -> None:
    render_harness = r"""
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { StudioShell } from "./frontend/src/app/StudioShell.jsx";
import { createI18n } from "./frontend/src/i18n/index.jsx";

const html = renderToStaticMarkup(React.createElement(StudioShell));
const i18n = createI18n({ window: null, document: null, storage: null, prepaint: false, exposeGlobal: false });
const conflicts = i18n.getConflicts();
i18n.dispose();
console.log(JSON.stringify({ html, conflicts }));
"""
    proc = run_frontend_esm(render_harness, loader="jsx")
    payload = json.loads(proc.stdout.strip().splitlines()[-1])
    assert payload["conflicts"] == [], f"Catalog conflicts: {payload['conflicts']}"

    parsed = _parse_html(payload["html"])

    edition_opts = _select_options(parsed, "edition-language-select")
    assert edition_opts == []
    add_opts = _select_options(parsed, "edition-add-language-select")
    assert [v for v, _, _ in add_opts] == CANONICAL_14
    assert all(has_i18n for _, _, has_i18n in add_opts)

    source_opts = _select_options(parsed, "edition-source-select")
    assert [v for v, _, _ in source_opts] == ["", *CANONICAL_14, "other"]

    tts_opts = {v: (lbl, has_i18n) for v, lbl, has_i18n in _select_options(parsed, "settings-tts-engine")}
    assert tts_opts["espeak"] == ("eSpeak NG (CPU)", False)
    assert tts_opts["supertonic"] == ("Supertonic 3 (CPU · tiếng Anh)", True)

    ui_opts = [(v, lbl) for v, lbl, _ in _select_options(parsed, "ui-language-select")]
    assert ui_opts == [("vi", "Tiếng Việt"), ("en", "English")]

    for retired_id in (
        "edition-purpose-select",
        "edition-commercial-consent",
        "settings-commercial-mode",
        "edition-rights-pill",
    ):
        assert parsed.by_id(retired_id) is None

    static_audit = _StaticI18nHtmlAuditParser()
    static_audit.feed(payload["html"])
    assert static_audit.unannotated_vi_text == []
    assert static_audit.unannotated_vi_attrs == []


def test_reader_and_translation_dir_auto_for_arabic_vs_ltr_sources() -> None:
    render_harness = r"""
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createI18n } from "./frontend/src/i18n/index.jsx";
import { createI18nHelpers } from "./frontend/src/features/reader/i18n.js";
import { ReaderCardsWindow } from "./frontend/src/features/reader/components/ReaderView.jsx";
import { TranslationCompareView } from "./frontend/src/features/reader/components/TranslationView.jsx";
import { buildCardViewModel, createCardLabelsGetter, createReaderStore } from "./frontend/src/features/reader/readerStore.js";
import { buildCompareViewProps, createRowLabelsGetter, createTranslationStore } from "./frontend/src/features/reader/translationStore.js";

const i18n = createI18n({ window: null, document: null, storage: null, prepaint: false, exposeGlobal: false });
i18n.setLocale("en", { persist: false });
const helpers = createI18nHelpers({ i18n });
const noop = () => {};
const handlers = Object.fromEntries(
  ["onPlay", "onStartEdit", "onDraftChange", "onSave", "onCancelEdit", "onPreview", "onKeep", "onAcceptGenerated", "onPrevPage", "onNextPage"].map((k) => [k, noop]),
);

function renderCompare(sourceLang, speaker, sources) {
  const store = createTranslationStore();
  Object.assign(store.state, { editionLanguage: "vi", editionMode: "translation", currentPage: 0, totalPages: 2, editingSpanId: 202, editingDraft: "Bản nháp chương 1." });
  const rows = [
    { ordinal: 0, span_id: 201, row_key: "span:201", role: "narrator", speaker_id: "SYS_NARRATOR", speaker_label: "Người kể chuyện", is_narrator: true, source_text: sources[0], translated_text: "Xin chào thế giới! Chương 1.", generated_text: "Xin chào cả thế giới!", translation_status: "translated", needs_review: true, edited: true },
    { ordinal: 1, span_id: 202, row_key: "span:202", role: "character:1", speaker_id: "char_1", speaker_label: speaker, is_narrator: false, source_text: sources[1], translated_text: "Bắt đầu ngay bây giờ nhé?", translation_status: "translated" },
    { ordinal: 2, span_id: 203, row_key: "span:203", role: "narrator", speaker_id: "SYS_NARRATOR", speaker_label: "Người kể chuyện", is_narrator: true, source_text: sources[2], translated_text: null, translation_status: "pending" },
  ];
  const payload = {
    project_id: "proj-bidi", chapter_id: 1, active_run_number: 1, included: true, editable: true, source_mode: "spans",
    analysis_complete: true, translation_state: "partial", source_language: sourceLang, target_language: "vi",
    offset: 0, total_count: 45, translated_count: 2, stale_count: 0, rows,
  };
  const props = buildCompareViewProps(payload, store.state, { previewSpanId: null, previewStatus: "idle" }, helpers, createRowLabelsGetter(helpers).getRowLabels(), handlers);
  return renderToStaticMarkup(React.createElement(TranslationCompareView, props));
}

const arabicCompareHtml = renderCompare("ar", "Layla", ["مرحباً بالعالم! الفصل 1.", "هل نبدأ الآن؟ 2026", "السطر الثالث."]);
const frenchCompareHtml = renderCompare("fr", "Camille", ["Bonjour le monde ! Chapitre 1.", "On commence maintenant ? 2026", "Troisième ligne."]);

const readerStore = createReaderStore();
Object.assign(readerStore.state, { editionLanguage: "ar", audioAvailable: true, editingSpanId: 302, editingDraft: "نسخة مسودة 2026!" });
const readerPreview = { previewSpanId: null, previewStatus: "idle" };
const readerCards = [
  { ordinal: 0, span_id: 301, role: "narrator", speaker_id: "SYS_NARRATOR", speaker_label: "Người kể chuyện", is_narrator: true, language: "ar", text: "مرحباً بالعالم! 123", needs_review: true, edited: true, generated_text: "مرحباً مجدداً! 2" },
  { ordinal: 1, span_id: 302, role: "character:1", speaker_id: "char_1", speaker_label: "Layla", is_narrator: false, language: "ar", text: "نص للتحرير.", editable: true },
  { ordinal: 2, span_id: 303, role: "narrator", speaker_id: "SYS_NARRATOR", speaker_label: "Người kể chuyện", is_narrator: true, language: "fr", text: "Bonjour le monde !" },
  { ordinal: 3, span_id: 304, role: "narrator", speaker_id: "SYS_NARRATOR", speaker_label: "Người kể chuyện", is_narrator: true, language: "vi", text: "Xin chào thế giới!" },
].map((card) => buildCardViewModel(card, readerStore.state, readerPreview, helpers));

const readerHtml = renderToStaticMarkup(
  React.createElement(ReaderCardsWindow, { pages: [{ pageIndex: 0, cards: readerCards }], labels: createCardLabelsGetter(helpers).getCardLabels(), handlers }),
);

i18n.dispose();
console.log(JSON.stringify({ arabicCompareHtml, frenchCompareHtml, readerHtml }));
"""
    proc = run_frontend_esm(render_harness, loader="jsx")
    payload = json.loads(proc.stdout.strip().splitlines()[-1])

    ui_compare_classes = (
        "pt-shell", "pt-head", "pt-columns-head", "pt-col-title", "pt-lang-tag",
        "pt-meta", "pt-rows", "pt-row", "pt-row-grid", "pt-row-speaker",
        "pt-review-note", "pt-sentence-btn", "pt-pager", "pt-btn",
    )
    ar_parsed = _parse_html(payload["arabicCompareHtml"])
    fr_parsed = _parse_html(payload["frenchCompareHtml"])

    for src_lang, parsed in (("ar", ar_parsed), ("fr", fr_parsed)):
        assert [(el.attrs.get("lang"), el.attrs.get("dir")) for el in parsed.by_class("pt-source")] == [(src_lang, "auto")] * 3
        assert [(el.attrs.get("lang"), el.attrs.get("dir")) for el in parsed.by_class("pt-target")] == [("vi", "auto")]
        assert [(el.attrs.get("lang"), el.attrs.get("dir")) for el in parsed.by_class("pt-edit-textarea")] == [("vi", "auto")]
        cands = parsed.by_class("pt-review-candidate")
        assert len(cands) == 1 and cands[0].attrs.get("lang") == "vi" and cands[0].attrs.get("dir") == "auto"
        assert cands[0].text == "New translation: Xin chào cả thế giới!"
        bdis = parsed.by_tag("bdi")
        assert len(bdis) == 1 and bdis[0].attrs.get("dir") == "auto" and bdis[0].text == "Xin chào cả thế giới!"
        # Localized placeholder stays in UI direction (no dir="auto").
        placeholders = parsed.by_class("pt-placeholder")
        assert len(placeholders) == 1 and placeholders[0].attrs.get("lang") == "en" and placeholders[0].attrs.get("dir") is None
        for cls in ui_compare_classes:
            els = parsed.by_class(cls)
            assert els and all(el.attrs.get("dir") is None for el in els), f".{cls} must stay in UI direction"

    assert [el.text for el in ar_parsed.by_class("pt-col-title")] == [el.text for el in fr_parsed.by_class("pt-col-title")]
    assert [el.text for el in ar_parsed.by_class("pt-sentence-btn")] == [el.text for el in fr_parsed.by_class("pt-sentence-btn")]
    assert [el.text for el in ar_parsed.by_class("pt-lang-tag")] == ["Arabic", "Vietnamese"]
    assert [el.text for el in fr_parsed.by_class("pt-lang-tag")] == ["French", "Vietnamese"]

    reader_parsed = _parse_html(payload["readerHtml"])
    assert [(el.attrs.get("lang"), el.attrs.get("dir")) for el in reader_parsed.by_class("reader-card-text")] == [
        ("ar", "auto"),
        ("fr", "auto"),
        ("vi", "auto"),
    ]
    assert [(el.attrs.get("lang"), el.attrs.get("dir")) for el in reader_parsed.by_class("reader-edit-textarea")] == [("ar", "auto")]
    r_cands = reader_parsed.by_class("reader-review-candidate")
    assert len(r_cands) == 1 and r_cands[0].attrs.get("lang") == "ar" and r_cands[0].attrs.get("dir") == "auto"
    assert r_cands[0].text == "New translation: مرحباً مجدداً! 2"
    r_bdis = reader_parsed.by_tag("bdi")
    assert len(r_bdis) == 1 and r_bdis[0].attrs.get("dir") == "auto" and r_bdis[0].text == "مرحباً مجدداً! 2"
    for cls in ("reader-card", "reader-card-head", "card-play-btn", "speaker-pill", "reader-review-note", "reader-sentence-btn", "reader-status-chip"):
        els = reader_parsed.by_class(cls)
        assert els and all(el.attrs.get("dir") is None for el in els), f".{cls} must stay in UI direction"
