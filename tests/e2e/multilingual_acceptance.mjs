// Real Chromium/Edge CDP acceptance check for StoryAudiobook multilingual Studio workflow:
// 1. Open the English original and verify its edition selector, read-only cards and merged audio digest.
// 2. Switch to Mandarin (zh) -> inline edit sentence -> preview edited sentence audio -> save edit
// 3. Verify retained 'Previous Export' (Bản xuất trước) appears and plays in listening dock
// 4. Switch back to EN -> reload page -> verify EN persists and saved old EN URL returns identical bytes
// 5. Assert zero console/page/CSP errors and zero horizontal overflow

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { withBrowserSession } from "./cdp_harness.mjs";
import { chooseAudioVersion } from "./audio_version_helpers.mjs";

const cfg = JSON.parse(process.argv[2] || "{}");
assert.ok(cfg.url, "Expected server base URL");
assert.ok(cfg.chromeBin, "Expected Chrome/Edge binary");
assert.ok(cfg.projectId, "Expected projectId");
assert.ok(cfg.editSpanId, "Expected editSpanId");
assert.ok(cfg.editedZhText, "Expected editedZhText");
assert.ok(cfg.expectedEnMergedUrl, "Expected expectedEnMergedUrl");
assert.ok(cfg.expectedEnSha256, "Expected expectedEnSha256");

async function fetchUrlSha256AndLen(session, relOrAbsUrl) {
  const res = await session.evalJs(`(async () => {
    const resp = await fetch(${JSON.stringify(relOrAbsUrl)}, { cache: "no-store" });
    const buf = await resp.arrayBuffer();
    const bytes = new Uint8Array(buf);
    let binary = "";
    const step = 0x8000;
    for (let i = 0; i < bytes.length; i += step) {
      binary += String.fromCharCode(...bytes.subarray(i, i + step));
    }
    return {
      ok: resp.ok,
      status: resp.status,
      contentType: resp.headers.get("content-type") || "",
      byteLength: bytes.byteLength,
      b64: btoa(binary),
    };
  })()`);
  assert.equal(res.ok, true, `Expected HTTP 200 fetching ${relOrAbsUrl}, got ${res.status}`);
  const raw = Buffer.from(res.b64, "base64");
  const sha256 = createHash("sha256").update(raw).digest("hex");
  return { status: res.status, contentType: res.contentType, byteLength: raw.byteLength, sha256 };
}

async function main() {
  await withBrowserSession(
    {
      chromeBin: cfg.chromeBin,
      viewport: { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false },
      artifactDir: cfg.artifactDir || "",
      sessionLabel: "multilingual-acceptance",
    },
    async (session) => {
      await session.navigate(cfg.url);

      // 1) Initial EN original edition state
      await session.waitFor(
        `(() => {
          const bar = document.getElementById("edition-bar");
          const cards = document.querySelectorAll("#reader-cards .reader-card");
          return Boolean(bar && !bar.hidden && cards.length >= 3);
        })()`,
        { timeoutMs: 12000, label: "initial EN edition and reader cards loaded" },
      );

      const enState = await session.evalJs(`(() => {
        const sel = document.getElementById("edition-language-select");
        const opts = Array.from(sel?.options || []).map((o) => o.value);
        const cardsText = Array.from(document.querySelectorAll("#reader-cards .reader-card-text"))
          .map((el) => el.textContent.trim())
          .join("\\n");
        const overflow = document.documentElement.scrollWidth - window.innerWidth;
        return {
          langVal: sel?.value || "",
          options: opts,
          addOptions: Array.from(document.getElementById("edition-add-language-select")?.options || []).map((o) => o.value),
          modeText: document.getElementById("edition-mode-badge")?.textContent.trim() || "",
          mergedHref: document.getElementById("download-merged-link")?.getAttribute("href") || "",
          editButtons: document.querySelectorAll('#reader-cards [data-reader-sentence-action="edit"]').length,
          textareas: document.querySelectorAll("#reader-cards textarea").length,
          cardsText,
          overflow,
        };
      })()`);

      assert.equal(enState.langVal, "en", `Expected initial edition 'en', got ${enState.langVal}`);
      assert.ok(enState.options.includes("en"), "Saved audio selector includes the English original");
      assert.deepEqual(enState.addOptions, [
        "vi", "en", "zh", "ja", "ko", "fr", "de", "es", "it", "pt", "ru", "hi", "th", "id",
      ]);
      assert.ok(enState.mergedHref.includes("language=en"), `Expected EN merged download link: ${enState.mergedHref}`);
      assert.equal(enState.editButtons, 0, "Original EN mode must not expose inline sentence edit buttons");
      assert.equal(enState.textareas, 0, "Original EN mode must have zero textareas");
      assert.ok(enState.cardsText.includes("Alice") && enState.cardsText.includes("Bob"), "Expected Alice & Bob EN text");
      assert.ok(enState.overflow <= 1, `Unexpected desktop horizontal overflow: ${enState.overflow}px`);

      // Verify old English merged MP3 bytes before switching
      const enAudioBefore = await fetchUrlSha256AndLen(session, cfg.expectedEnMergedUrl);
      assert.equal(enAudioBefore.sha256, cfg.expectedEnSha256, "Initial EN merged audio SHA-256 mismatch");

      // 2) Switch to Mandarin (zh) via edition selector
      await chooseAudioVersion(session, "zh");
      const spanSelector = `#reader-cards .reader-card[data-span-id="${cfg.editSpanId}"]`;
      await session.waitFor(
        `(() => {
          const sel = document.getElementById("edition-language-select");
          const card = document.querySelector(${JSON.stringify(spanSelector)});
          const txt = card?.querySelector(".reader-card-text")?.textContent || "";
          return sel?.value === "zh" && txt.includes("银色罗盘");
        })()`,
        { timeoutMs: 12000, label: "Mandarin edition cards rendered" },
      );

      // 3) Edit Mandarin sentence inline, preview edited text, then save
      await session.evalJs(`(() => {
        const btn = document.querySelector(${JSON.stringify(`${spanSelector} [data-reader-sentence-action="edit"]`)});
        if (!btn) throw new Error("Missing edit button for Mandarin card");
        btn.click();
      })()`);
      await session.waitFor(`Boolean(document.querySelector('#reader-cards .reader-edit-textarea'))`, {
        timeoutMs: 6000,
        label: "Mandarin sentence edit textarea opened",
      });

      await session.evalJs(`(() => {
        const ta = document.querySelector("#reader-cards .reader-edit-textarea");
        ta.value = ${JSON.stringify(cfg.editedZhText)};
        ta.dispatchEvent(new Event("input", { bubbles: true }));
        const pvBtn = document.querySelector('#reader-cards [data-reader-sentence-action="preview"]');
        if (!pvBtn) throw new Error("Missing preview button for edited Mandarin sentence");
        pvBtn.click();
      })()`);
      await session.waitFor(
        `Boolean(document.querySelector("audio.reader-preview-audio")?.getAttribute("src"))`,
        { timeoutMs: 12000, label: "Mandarin sentence preview audio loaded" },
      );
      const previewSrc = await session.evalJs(
        `document.querySelector("audio.reader-preview-audio")?.getAttribute("src") || ""`,
      );
      assert.ok(previewSrc.includes("/voices/preview/"), `Expected preview audio URL, got ${previewSrc}`);
      const previewAudio = await fetchUrlSha256AndLen(session, previewSrc);
      assert.ok(previewAudio.byteLength > 100, `Expected non-empty preview audio, got ${previewAudio.byteLength} bytes`);

      // Save the manual Mandarin edit
      await session.evalJs(`(() => {
        const saveBtn = document.querySelector('#reader-cards [data-reader-sentence-action="save"]');
        if (!saveBtn) throw new Error("Missing save button for Mandarin sentence");
        saveBtn.click();
      })()`);
      await session.waitFor(
        `(() => {
          const ta = document.querySelector("#reader-cards .reader-edit-textarea");
          const txt = document.querySelector(${JSON.stringify(`${spanSelector} .reader-card-text`)})?.textContent || "";
          const prevBox = document.getElementById("output-previous-export");
          return !ta && txt.includes(${JSON.stringify(cfg.editedZhText)}) && Boolean(prevBox && !prevBox.hidden);
        })()`,
        { timeoutMs: 12000, label: "Mandarin edit saved and previous export revealed" },
      );

      // 4) Play retained previous export in listening dock
      await session.evalJs(`document.getElementById("play-previous-export-btn").click()`);
      await session.waitFor(
        `(() => {
          const dock = document.getElementById("listening-dock");
          const badge = document.getElementById("player-track-badge")?.textContent || "";
          return Boolean(dock && !dock.hidden && badge.includes("Bản xuất trước"));
        })()`,
        { timeoutMs: 8000, label: "Previous export loaded into listening dock" },
      );

      // 5) Switch back to English, reload browser, verify EN persists & old EN URL bytes are identical
      await chooseAudioVersion(session, "en");
      await session.waitFor(
        `(() => {
          const sel = document.getElementById("edition-language-select");
          const txt = document.getElementById("reader-cards")?.textContent || "";
          return sel?.value === "en" && txt.includes("lantern");
        })()`,
        { timeoutMs: 12000, label: "Switched back to EN original edition" },
      );

      // Full page reload
      await session.navigate(cfg.url);
      await session.waitFor(
        `(() => {
          const sel = document.getElementById("edition-language-select");
          const href = document.getElementById("download-merged-link")?.getAttribute("href") || "";
          return sel?.value === "en" && href.includes("language=en");
        })()`,
        { timeoutMs: 12000, label: "EN edition persisted across browser reload" },
      );

      const enAudioAfter = await fetchUrlSha256AndLen(session, cfg.expectedEnMergedUrl);
      assert.equal(
        enAudioAfter.sha256,
        cfg.expectedEnSha256,
        "Saved old EN merged MP3 URL bytes changed after ZH edit/preview and EN restore/reload",
      );

      session.assertNoErrors();
      console.log(
        JSON.stringify({
          ok: true,
          enSha256: enAudioAfter.sha256,
          enBytes: enAudioAfter.byteLength,
          previewBytes: previewAudio.byteLength,
        }),
      );
    },
  );
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
