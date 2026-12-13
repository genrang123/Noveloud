"""Audio-version selection reuses persisted editions and the current source."""

from __future__ import annotations

from pathlib import Path

from _frontend_esm_support import run_frontend_esm
from _studio_browser_harness import run_studio_browser_unit


def test_saved_audio_versions_and_add_language_are_separate_and_localized() -> None:
    script = r"""
import assert from "node:assert/strict";
import { createI18n } from "./frontend/src/i18n/index.jsx";
import { deriveEditionBarViewModel } from "./frontend/src/features/studio/presentation/viewModels.js";
import { configuredAudioLanguages } from "./frontend/src/features/studio/audioVersions.js";

const i18n = createI18n({ window: null, document: null, storage: null, prepaint: false, exposeGlobal: false });
const edition = { language: "en", mode: "original", source_language: "en-GB", source_confirmed: true,
  audio_languages: [" en ", "fr", "EN", null], available_languages: ["en", "fr", "ja"] };
const detail = { id: "book", active_run_number: 3, selected_volume_id: 2, edition };
const derive = (extra = {}) => deriveEditionBarViewModel({ detail, edition, ...extra }, { t: i18n.t, uiLocale: () => i18n.locale });
assert.deepEqual(configuredAudioLanguages(edition), ["en", "fr"]);
assert.deepEqual(configuredAudioLanguages({ language: "ja" }), ["ja"]);
assert.deepEqual(configuredAudioLanguages({ language: "fr", audio_languages: ["en"] }), ["en", "fr"]);
for (const locale of ["vi", "en"]) {
  i18n.setLocale(locale, { persist: false });
  const vm = derive({ editionAddOpen: true, editionAddLanguage: "ja" });
  assert.deepEqual(vm.languageOptions.map((opt) => opt.value), ["en", "fr"]);
  assert.match(vm.languageOptions[0].label, locale === "en" ? /Original/ : /Nguyên tác/);
  assert.match(vm.languageOptions[1].label, locale === "en" ? /Translated/ : /Bản dịch/);
  assert.deepEqual(vm.addLanguage.options.map((opt) => opt.value), ["en", "fr", "ja"]);
  assert.equal(vm.addLanguage.value, "ja");
  assert.equal(vm.addLanguage.hidden, false);
  assert.equal(vm.addLanguage.submitText, locale === "en" ? "Add audio version" : "Thêm bản âm thanh");
  const existing = derive({ editionAddLanguage: "fr" }).addLanguage;
  assert.equal(existing.submitText, locale === "en" ? "Open existing version" : "Mở bản đã có");
  assert.match(existing.options.find((opt) => opt.value === "fr").label, locale === "en" ? /Saved/ : /Đã có/);
  for (const flags of [{ editionBusy: true }, { busyUpload: true }, { detail: { ...detail, job: { active: true } } }]) {
    const busy = derive(flags);
    assert.equal(busy.languageDisabled, true);
    assert.equal(busy.addLanguage.disabled, true);
    assert.equal(busy.addLanguage.submitDisabled, true);
    assert.equal(busy.sourceBar.selectDisabled, true);
  }
}
i18n.dispose();
console.log("AUDIO_VERSION_MODELS_OK");
"""
    assert "AUDIO_VERSION_MODELS_OK" in run_frontend_esm(script).stdout


def test_audio_version_mutations_keep_run_guards_and_never_start_generation() -> None:
    script = r"""
import assert from "node:assert/strict";
import { createEditionsModule } from "./frontend/src/features/studio/editions.js";
import { createWorkspacePresentationStore } from "./frontend/src/features/studio/presentation/store.js";
export default async function () {
  const noop = () => {};
  const requests = [], loaded = [], focused = [], toasts = [];
  const state = { selectedProjectId: "book", selectedVolumeId: 2, editionReqSeq: 0, editionBusy: false,
    projectDetail: { id: "book", title: "Book", active_run_number: 3, selected_volume_id: 2,
      edition: { language: "en", mode: "original", source_language: "en-GB", source_confirmed: true,
        audio_languages: ["en", "fr"] }, chapters: [] } };
  const els = { editionLanguageSelect: {}, editionAddToggle: {}, editionAddLanguageSelect: { value: "ja" } };
  const presentation = createWorkspacePresentationStore();
  let failCode = "";
  const actions = { safeFocus: (el) => focused.push(el), getSelectedChapter: () => null,
    renderSidebarEditionEngineControl: noop, renderProjectList: noop, renderVolumeAndChapters: noop,
    renderOutputPane: noop, renderReaderChapterInclusion: noop, clearPhaseStripAndPanels: noop,
    syncPlayerForChapter: noop, loadVoices: noop, loadProject: async () => loaded.push("reload"),
    apiRequest: async (url, options) => {
      const body = JSON.parse(options.body);
      requests.push({ url, method: options.method, body });
      if (failCode) { const err = new Error("stale"); err.code = failCode; throw err; }
      const detail = state.projectDetail;
      return { ...detail, edition: { ...detail.edition, language: body.language,
        mode: body.language === "en" ? "original" : "translate",
        audio_languages: [...new Set([...detail.edition.audio_languages, body.language])] } };
    },
  };
  const mod = createEditionsModule({ state, els, actions, notify: noop, workspacePresentation: presentation,
    core: { t: (s, params = {}) => s.replace(/\{(\w+)\}/g, (_, key) => params[key] || ""), uiLocale: () => "en",
      showToast: (...args) => toasts.push(args), formatDurationMs: () => "",
      readerApi: () => ({ loadChapter: async (args) => loaded.push(args) }) } });
  Object.assign(actions, mod);
  await mod.selectAudioVersion("en");
  await mod.selectAudioVersion("ja"); // A new language cannot bypass Add language.
  assert.equal(requests.length, 0);
  await mod.selectAudioVersion("fr");
  assert.deepEqual(requests[0], { url: "/api/projects/book/edition", method: "PATCH", body: {
    language: "fr", expected_run_number: 3, expected_language: "en", volume_id: 2 } });
  assert.equal(state.projectDetail.edition.source_language, "en-GB");
  assert.equal(focused.at(-1), els.editionLanguageSelect);
  mod.toggleEditionAddLanguage();
  mod.handleEditionAddLanguageChange("ja");
  await mod.handleEditionAddLanguageSubmit();
  assert.deepEqual(requests[1].body, { language: "ja", expected_run_number: 3, expected_language: "fr", volume_id: 2 });
  assert.deepEqual(state.projectDetail.edition.audio_languages, ["en", "fr", "ja"]);
  assert.equal(presentation.getSlice("edition").addLanguage.hidden, true);
  for (const flag of ["editionBusy", "busyUpload"]) {
    state[flag] = true;
    await mod.selectAudioVersion("en");
    state[flag] = false;
  }
  state.projectDetail.job = { active: true };
  await mod.selectAudioVersion("en");
  state.projectDetail.job = { active: false };
  assert.equal(requests.length, 2);
  failCode = "stale_language";
  await mod.selectAudioVersion("en");
  assert.equal(loaded.at(-1), "reload");
  assert.equal(state.editionBusy, false);
  assert.ok(requests.every((req) => req.url.endsWith("/edition") && req.method === "PATCH"), "No import, run, AI or TTS request is issued");
  assert.ok(loaded.slice(0, -1).every((args) => args.detail.edition.source_language === "en-GB"));
  presentation.dispose();
  console.log("AUDIO_VERSION_MUTATIONS_OK");
}
"""
    assert "AUDIO_VERSION_MUTATIONS_OK" in run_frontend_esm(script).stdout


def test_add_language_keyboard_focus_and_live_locale(tmp_path: Path) -> None:
    setup = r"""
const fixture = await window.__studioFixture.mountStudioFixture({ autoStart: false, features: ["i18n"], registerControls: true });
window.__audioFixture = fixture;
const { session } = fixture;
session.state.projectDetail = { id: "book", active_run_number: 2, selected_volume_id: 1,
  edition: { language: "en", mode: "original", source_language: "en-GB", source_confirmed: true, audio_languages: ["en", "fr"] } };
session.actions.renderEditionBar(session.state.projectDetail);
"""
    test = r"""
const { assert, flush, byId, dispatch } = window.__studioTest;
const { session, services } = window.__audioFixture;
await flush();
assert.deepStrictEqual(Array.from(byId("edition-language-select").querySelectorAll("option")).map((opt) => opt.value), ["en", "fr"]);
byId("edition-add-toggle").click();
await flush();
assert.strictEqual(byId("edition-add-form").hidden, false);
assert.strictEqual(document.activeElement, byId("edition-add-language-select"));
const select = byId("edition-add-language-select");
const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value").set;
setter.call(select, "fr");
dispatch(select, "change");
await flush();
assert.strictEqual(byId("edition-add-submit").textContent.trim(), "Mở bản đã có");
assert.strictEqual(new FormData(byId("edition-add-form")).get("language"), "fr");
services.i18n.setLocale("en", { persist: false });
session.actions.renderEditionBar(session.state.projectDetail);
await flush();
assert.strictEqual(byId("edition-add-language-select").value, "fr", "Locale changes preserve the language draft");
assert.strictEqual(byId("edition-add-submit").textContent.trim(), "Open existing version");
assert.strictEqual(byId("edition-add-toggle").textContent.trim(), "Add language");
dispatch(select, "keydown", { key: "Escape" });
await flush();
assert.strictEqual(byId("edition-add-form").hidden, true);
assert.strictEqual(document.activeElement, byId("edition-add-toggle"));
byId("edition-add-toggle").click();
await flush();
session.state.projectDetail = { ...session.state.projectDetail, active_run_number: 3 };
session.actions.renderEditionBar(session.state.projectDetail);
await flush();
assert.strictEqual(byId("edition-add-form").hidden, true, "Changing run closes the language draft");
"""
    run_studio_browser_unit(
        session_label="audio-version-keyboard",
        cases=[{"name": "audio-version-keyboard", "setupJs": setup, "testJs": test}],
        tmp_path=tmp_path,
        reduced_motion=True,
    )
