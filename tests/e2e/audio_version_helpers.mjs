import assert from "node:assert/strict";

/** Choose a saved audio version or add one from the existing source in Studio. */
export async function chooseAudioVersion(session, language) {
  const exists = await session.evalJs(`(() => {
    const select = document.getElementById("edition-language-select");
    return Array.from(select?.querySelectorAll("option") || []).some((opt) => opt.value === ${JSON.stringify(language)});
  })()`);
  if (exists) {
    await session.evalJs(`(() => {
      const select = document.getElementById("edition-language-select");
      select.value = ${JSON.stringify(language)};
      select.dispatchEvent(new Event("change", { bubbles: true }));
    })()`);
    return;
  }
  await session.evalJs(`document.getElementById("edition-add-toggle").click()`);
  await session.waitFor(`!document.getElementById("edition-add-form")?.hidden`);
  await session.evalJs(`(() => {
    const select = document.getElementById("edition-add-language-select");
    const setValue = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value").set;
    setValue.call(select, ${JSON.stringify(language)});
    select.dispatchEvent(new Event("change", { bubbles: true }));
  })()`);
  await session.evalJs(`document.getElementById("edition-add-form").requestSubmit()`);
}

/** Select by phase identity because original-language versions have four tabs. */
export async function selectStudioPhase(session, value) {
  const found = await session.evalJs(`(() => {
    const strip = document.getElementById("phase-strip");
    const value = ${JSON.stringify(value)};
    const tab = Array.from(strip?.shadowRoot?.querySelectorAll('button[role="tab"]') || []).find((item) => item.dataset.value === value);
    if (tab) { tab.click(); return true; }
    const index = Array.from(strip?.querySelectorAll("option") || []).findIndex((opt) => opt.value === value);
    if (index < 0) return false;
    strip.selected = index;
    strip.dispatchEvent(new CustomEvent("change", { detail: { index, value } }));
    return true;
  })()`);
  assert.equal(found, true, `Expected visible Studio phase ${value}`);
}
