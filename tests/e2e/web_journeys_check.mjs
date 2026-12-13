// Real Chromium/Edge CDP end-to-end journeys for StoryAudiobook's 4-column Light Studio:
// 1. Clean load (0 inline <style>, 0 CSP/console errors) -> + Create EPUB import -> chapters visible,
//    untranslated chapter hides raw source text -> F5 reload keeps same project
// 2. Settings dialog (<sakuga-tabs> 3 tabs) -> edit/save safe AI options -> reload persistence
// 3. Generate Output -> frozen consent dialog -> 5-phase mock pipeline -> read-only translated cards
//    (zero textarea/edit buttons) + Active Voices -> assign & lock voice via #voice-dialog
// 4. Real MP3 playback, seek range & ±15s, Playback Speed, Auto Scroll, chapter & Export Final Output MP3 SHA-256
// 5. Import 2nd EPUB -> verify removed header menu/dialogs, distinctive active library tile,
//    hidden/visible listening dock, and active-tile re-click reload preserving reading position
// 6. Responsive 1920x1080 (bounded centered reader), 960x600 (Output drawer + Escape) & 390x844 (Library & Output drawers + Escape + 0px overflow)

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, readdirSync, readFileSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { withBrowserSession } from "./cdp_harness.mjs";

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function dispatchKey(session, { key, code, keyCode, shift = false }) {
  const modifiers = shift ? 8 : 0;
  const textProps = key === "Enter" ? { text: "\r", unmodifiedText: "\r" } : {};
  await session.send("Input.dispatchKeyEvent", {
    type: "keyDown",
    key,
    code,
    windowsVirtualKeyCode: keyCode,
    nativeVirtualKeyCode: keyCode,
    modifiers,
    ...textProps,
  });
  await session.send("Input.dispatchKeyEvent", {
    type: "keyUp",
    key,
    code,
    windowsVirtualKeyCode: keyCode,
    nativeVirtualKeyCode: keyCode,
    modifiers,
  });
}

async function enableBrowserDownloads(session, downloadDir) {
  try {
    await session.send("Browser.setDownloadBehavior", {
      behavior: "allow",
      downloadPath: downloadDir,
      eventsEnabled: false,
    });
  } catch {
    await session.send("Page.setDownloadBehavior", {
      behavior: "allow",
      downloadPath: downloadDir,
    });
  }
}

async function waitForDownloadedFile(downloadDir, prevNames, { timeoutMs = 10000 } = {}) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const entries = readdirSync(downloadDir).filter(
      (name) => !name.endsWith(".crdownload") && !name.endsWith(".tmp") && !prevNames.has(name),
    );
    if (entries.length > 0) {
      const fullPath = join(downloadDir, entries[0]);
      try {
        const size1 = statSync(fullPath).size;
        if (size1 > 0) {
          await sleep(60);
          const size2 = statSync(fullPath).size;
          if (size2 === size1) {
            const bytes = readFileSync(fullPath);
            return {
              filename: entries[0],
              byteLength: bytes.byteLength,
              sha256: createHash("sha256").update(bytes).digest("hex"),
            };
          }
        }
      } catch {
        // Wait for browser to finish closing file handle.
      }
    }
    await sleep(50);
  }
  throw new Error(`Timed out waiting for browser download in ${downloadDir}`);
}

async function assertDrawerKeyboardContainment(session, { openerId, drawerId, label }) {
  await session.evalJs(`(() => {
    const opener = document.getElementById(${JSON.stringify(openerId)});
    if (!opener) throw new Error("Missing drawer opener: " + ${JSON.stringify(openerId)});
    opener.focus();
  })()`);
  await dispatchKey(session, { key: "Enter", code: "Enter", keyCode: 13 });
  await session.waitFor(
    `document.getElementById(${JSON.stringify(drawerId)}).classList.contains("is-drawer-open")`,
    { timeoutMs: 4000, label: `${label}: drawer opens on Enter` },
  );

  const inspectActive = () =>
    session.evalJs(`(() => {
      const drawer = document.getElementById(${JSON.stringify(drawerId)});
      const reader = document.getElementById("reader-pane");
      const topbar = document.getElementById("mobile-topbar");
      const active = document.activeElement;
      return {
        inDrawer: Boolean(drawer && active && drawer.contains(active)),
        activeId: active?.id || "",
        activeTag: active?.tagName || "",
        activeClass: typeof active?.className === "string" ? active.className : "",
        readerInert: Boolean(reader && reader.inert),
        topbarInert: Boolean(topbar && topbar.inert),
        drawerRole: drawer?.getAttribute("role") || "",
        drawerModal: drawer?.getAttribute("aria-modal") || "",
      };
    })()`);

  const entered = await inspectActive();
  assert.equal(entered.inDrawer, true, `${label}: Enter must move focus inside #${drawerId}, got ${JSON.stringify(entered)}`);
  assert.equal(entered.readerInert, true, `${label}: #reader-pane must be inert while #${drawerId} is open`);
  assert.equal(entered.topbarInert, true, `${label}: #mobile-topbar must be inert while #${drawerId} is open`);
  assert.equal(entered.drawerRole, "dialog", `${label}: open drawer must expose role="dialog"`);
  assert.equal(entered.drawerModal, "true", `${label}: open drawer must expose aria-modal="true"`);

  const visited = [];
  let wrappedForward = false;
  for (let step = 0; step < 30; step += 1) {
    const cur = await inspectActive();
    assert.equal(cur.inDrawer, true, `${label}: Tab step ${step} escaped #${drawerId} to ${JSON.stringify(cur)}`);
    const sig = `${cur.activeTag}#${cur.activeId}.${cur.activeClass}`;
    if (step > 0 && sig === visited[0]) {
      wrappedForward = true;
      break;
    }
    visited.push(sig);
    await dispatchKey(session, { key: "Tab", code: "Tab", keyCode: 9 });
  }
  assert.ok(visited.length >= 2, `${label}: expected >= 2 visible tabbable controls in #${drawerId}, got ${JSON.stringify(visited)}`);
  assert.equal(wrappedForward, true, `${label}: Tab must cycle back to first control in #${drawerId}`);

  // Shift+Tab from first control must wrap back to last control inside the drawer
  await dispatchKey(session, { key: "Tab", code: "Tab", keyCode: 9, shift: true });
  const wrappedBack = await inspectActive();
  assert.equal(wrappedBack.inDrawer, true, `${label}: Shift+Tab escaped #${drawerId} to ${JSON.stringify(wrappedBack)}`);
  const backSig = `${wrappedBack.activeTag}#${wrappedBack.activeId}.${wrappedBack.activeClass}`;
  assert.equal(backSig, visited[visited.length - 1], `${label}: Shift+Tab from first control must wrap to last visible control`);
}

const [configArg] = process.argv.slice(2);
if (!configArg) {
  throw new Error("Expected JSON config argument");
}
const cfg = JSON.parse(configArg);

async function assertTranslatedReaderLayout(session, label, { bounded = false, fills = false } = {}) {
  const m = await session.evalJs(`(() => {
    const scroll = document.getElementById("reader-scroll");
    const cards = Array.from(document.querySelectorAll("#reader-cards .reader-card"));
    if (!scroll || cards.length < 2) throw new Error("Expected >= 2 translated reader cards");
    const sRect = scroll.getBoundingClientRect();
    const sStyle = getComputedStyle(scroll);
    const clientLeft = sRect.left + scroll.clientLeft;
    const clientRight = clientLeft + scroll.clientWidth;
    const paddedWidth = scroll.clientWidth - (parseFloat(sStyle.paddingLeft) || 0) - (parseFloat(sStyle.paddingRight) || 0);
    return {
      overflow: scroll.scrollWidth - scroll.clientWidth,
      paddedWidth,
      cards: cards.map((card) => {
        const cRect = card.getBoundingClientRect();
        const hRect = card.querySelector(".reader-card-head").getBoundingClientRect();
        const tRect = card.querySelector(".reader-card-text").getBoundingClientRect();
        return {
          cardWidth: cRect.width,
          leftGutter: tRect.left - clientLeft,
          rightGutter: clientRight - tRect.right,
          headLeftDiff: Math.abs(hRect.left - tRect.left),
          headRightDiff: Math.abs(hRect.right - tRect.right),
        };
      }),
    };
  })()`);

  assert.ok(m.overflow <= 1, `[${label}] Reader scroll overflow: ${m.overflow}px`);
  for (const [idx, c] of m.cards.entries()) {
    assert.ok(Math.abs(c.leftGutter - c.rightGutter) <= 2, `[${label}] Card #${idx} unbalanced gutters: L=${c.leftGutter.toFixed(1)}, R=${c.rightGutter.toFixed(1)}`);
    assert.ok(c.headLeftDiff <= 1 && c.headRightDiff <= 1, `[${label}] Card #${idx} header/text edge mismatch: L=${c.headLeftDiff.toFixed(1)}, R=${c.headRightDiff.toFixed(1)}`);
    assert.ok(c.cardWidth <= m.paddedWidth + 1, `[${label}] Card #${idx} exceeds padded reader: ${c.cardWidth.toFixed(1)} > ${m.paddedWidth.toFixed(1)}`);
    if (bounded) assert.ok(c.cardWidth < m.paddedWidth - 16 && c.cardWidth >= 480, `[${label}] Card #${idx} not bounded on wide viewport: ${c.cardWidth.toFixed(1)} / ${m.paddedWidth.toFixed(1)}`);
    if (fills) assert.ok(Math.abs(c.cardWidth - m.paddedWidth) <= 2, `[${label}] Card #${idx} did not fill narrow reader: ${c.cardWidth.toFixed(1)} vs ${m.paddedWidth.toFixed(1)}`);
  }
}

async function assertProjectLongPress(session) {
  const tile = '#project-list .rail-project-tile[aria-selected="false"]';
  const center = (selector) => session.evalJs(`(() => {
    const rect = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect();
    return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
  })()`);
  const title = await session.evalJs(`document.querySelector(${JSON.stringify(tile)}).getAttribute("aria-label")`);
  const activeProject = () => session.evalJs(`document.querySelector('#project-list [aria-selected="true"]').dataset.projectId`);
  const originalProject = await activeProject();
  await session.evalJs(`Promise.all(document.getElementById("library-drawer").getAnimations().map((animation) => animation.finished))`);
  const touch = async (selector) => session.send("Input.dispatchTouchEvent", {
    type: "touchStart", touchPoints: [await center(selector)],
  });
  const release = () => session.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });

  await touch(tile);
  await session.waitFor(`!document.getElementById("project-context-menu").hidden`, { label: "long press opens project menu" });
  await release();
  assert.equal(await session.evalJs(`document.getElementById("project-context-menu").hidden`), false, "Lifting the finger must keep the menu open");
  assert.equal(await activeProject(), originalProject);
  await touch("#project-context-rename-btn");
  await release();
  await session.waitFor(`document.getElementById("project-rename-dialog").open`, { label: "tap opens rename dialog" });
  assert.equal(await session.evalJs(`document.getElementById("project-rename-input").value`), title);
  await session.evalJs(`document.getElementById("project-rename-cancel-btn").click()`);
}

async function runWebJourneys() {
  await withBrowserSession(
    {
      chromeBin: cfg.chromeBin,
      viewport: { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false },
      reducedMotion: false,
      artifactDir: cfg.artifactDir || "",
      sessionLabel: "web-e2e",
    },
    async (session) => {
      // ------------------------------------------------------------------
      // Journey 1: Clean load, + Create EPUB import, hidden untranslated cards, F5 persistence
      // ------------------------------------------------------------------
      await session.navigate(cfg.baseUrl);
      await session.waitFor(
        `document.readyState === "complete" && Boolean(document.querySelector('meta[name="csrf-token"]')?.getAttribute("content")) && Boolean(customElements.get("sakuga-button")) && Boolean(customElements.get("sakuga-tabs")) && !document.getElementById("reader-empty").hidden`,
        { timeoutMs: 10000, label: "4-column light Studio bootstrap" },
      );

      const initialAudit = await session.evalJs(`(() => {
        const dock = document.getElementById("listening-dock");
        const dockRect = dock ? dock.getBoundingClientRect() : null;
        return {
          headStyles: document.querySelectorAll("head style").length,
          bodyStyles: document.querySelectorAll("body style").length,
          overflow: document.documentElement.scrollWidth - window.innerWidth,
          railBg: getComputedStyle(document.getElementById("project-rail")).backgroundColor,
          readerBg: getComputedStyle(document.getElementById("reader-pane")).backgroundColor,
          dockHidden: Boolean(dock?.hidden),
          dockHeight: dockRect ? dockRect.height : -1,
          hasDockBodyClass: document.body.classList.contains("has-listening-dock"),
          removedControlsPresent: [
            "project-actions-btn",
            "project-menu-panel",
            "open-phase-dialog-btn",
            "refresh-project-btn",
            "delete-project-btn",
            "phase-dialog",
            "delete-dialog",
          ].filter((id) => Boolean(document.getElementById(id))),
          runPickerInChapterPane: Boolean(document.querySelector("#chapter-pane #run-picker-wrap")),
          runPickerHidden: Boolean(document.getElementById("run-picker-wrap")?.hidden),
          emptyLibNestedButtons: document.querySelectorAll("#reader-empty sakuga-button button").length,
          emptyLibCtaTag: document.querySelector("#reader-empty .reader-empty-action-btn")?.tagName || null,
          emptyLibCtaShadowBtn: Boolean(document.querySelector("#reader-empty sakuga-button.reader-empty-action-btn")?.shadowRoot?.querySelector("button.btn")),
        };
      })()`);
      assert.equal(initialAudit.headStyles, 0, "Zero inline <style> allowed in <head>");
      assert.equal(initialAudit.bodyStyles, 0, "Zero inline <style> allowed in <body>");
      assert.ok(initialAudit.overflow <= 1, `Unexpected horizontal overflow on 1440px: ${initialAudit.overflow}px`);
      assert.equal(initialAudit.dockHidden, true, "Listening dock must be hidden on empty library");
      assert.equal(initialAudit.dockHeight, 0, "Hidden listening dock must reserve 0px height");
      assert.equal(initialAudit.hasDockBodyClass, false, "Body must not have has-listening-dock when empty");
      assert.deepEqual(initialAudit.removedControlsPresent, [], `Removed header menu/dialog IDs must not exist: ${JSON.stringify(initialAudit.removedControlsPresent)}`);
      assert.equal(initialAudit.runPickerInChapterPane, true, "Multi-run selector must live in #chapter-pane");
      assert.equal(initialAudit.runPickerHidden, true, "Multi-run selector must stay hidden when <= 1 run");
      assert.equal(initialAudit.emptyLibNestedButtons, 0, "Empty library CTA must never nest a light-DOM <button> inside <sakuga-button>");
      assert.equal(initialAudit.emptyLibCtaTag, "SAKUGA-BUTTON");
      assert.equal(initialAudit.emptyLibCtaShadowBtn, true);

      // Click + Create to open #create-dialog, then import EPUB with explicit Vietnamese audio output
      await session.evalJs(`document.getElementById("create-project-btn").click()`);
      await session.waitFor(`Boolean(document.getElementById("create-dialog")?.open)`, {
        timeoutMs: 5000,
        label: "create dialog opens",
      });
      await session.setFileInput("#import-file-input", [cfg.epubPath]);
      await session.waitFor(
        `Boolean(document.getElementById("project-import-dialog")?.open) && !document.getElementById("create-dialog").open && document.getElementById("project-import-source-select")?.value === "en" && !document.getElementById("project-import-submit-btn")?.disabled`,
        { timeoutMs: 10000, label: "import preview dialog opens with detected English source" },
      );
      await session.evalJs(`(() => {
        const audioSel = document.getElementById("project-import-audio-select");
        audioSel.value = "vi";
        audioSel.dispatchEvent(new Event("change", { bubbles: true }));
      })()`);
      await session.waitFor(
        `document.getElementById("project-import-audio-select")?.value === "vi" && document.getElementById("project-import-mode-badge")?.textContent.includes("Dịch") && !document.getElementById("project-import-submit-btn")?.disabled`,
        { timeoutMs: 5000, label: "import dialog updates summary to translate into Vietnamese" },
      );
      await session.evalJs(`document.getElementById("project-import-submit-btn").click()`);
      await session.waitFor(
        `document.querySelectorAll("#chapter-list .chapter-item").length === 2 && !document.getElementById("project-import-dialog").open && !document.getElementById("create-dialog").open && document.getElementById("toast-banner").getAttribute("tone") === "success"`,
        { timeoutMs: 10000, label: "EPUB import renders both chapters and confirms success" },
      );

      const imported = await session.evalJs(`(() => {
        const dock = document.getElementById("listening-dock");
        const activeTile = document.querySelector('#project-list .rail-project-tile[aria-selected="true"]');
        const emptyCta = document.querySelector("#reader-empty sakuga-button.reader-empty-action-btn");
        const emptyCtaShadow = emptyCta?.shadowRoot?.querySelector("button.btn") || null;
        const emptyCtaCs = emptyCtaShadow ? getComputedStyle(emptyCtaShadow) : null;
        return {
          headerTitle: document.getElementById("project-title").textContent.trim(),
          toastTone: document.getElementById("toast-banner").getAttribute("tone"),
          chapterTitles: Array.from(document.querySelectorAll("#chapter-list .chapter-item-title")).map((el) => el.textContent.trim()),
          readerCardCount: document.querySelectorAll("#reader-cards .reader-card").length,
          readerEmptyHidden: document.getElementById("reader-empty").hidden,
          readerEmptyText: document.getElementById("reader-empty").textContent.trim(),
          readerEmptyCtaText: emptyCta ? emptyCta.textContent.trim() : "",
          readerEmptyNestedButtons: document.querySelectorAll("#reader-empty sakuga-button button").length,
          readerEmptyShadowButtons: emptyCta?.shadowRoot?.querySelectorAll("button").length ?? 0,
          readerEmptyCtaFont: emptyCtaCs ? emptyCtaCs.fontFamily : "",
          readerEmptyCtaStyle: emptyCtaCs ? emptyCtaCs.fontStyle : "",
          readerEmptyCtaWeight: emptyCtaCs ? emptyCtaCs.fontWeight : "",
          lastProject: window.localStorage.getItem("story_audiobook_last_project"),
          dockHidden: Boolean(dock?.hidden),
          dockHeight: dock ? dock.getBoundingClientRect().height : -1,
          activeTileMarked: Boolean(activeTile && activeTile.classList.contains("is-active") && activeTile.getAttribute("aria-current") === "page"),
        };
      })()`);
      assert.ok(imported.headerTitle.includes(cfg.expectedTitle), `Expected title to contain ${cfg.expectedTitle}, got ${imported.headerTitle}`);
      assert.equal(imported.toastTone, "success", "Import should show success toast");
      assert.deepEqual(imported.chapterTitles, cfg.expectedChapters);
      assert.equal(imported.readerCardCount, 0, "Untranslated chapter must NEVER render raw source cards");
      assert.equal(imported.readerEmptyHidden, false, "Untranslated empty notice must be shown");
      assert.ok(imported.readerEmptyText.includes("Chưa có bản dịch"), `Expected untranslated notice, got: ${imported.readerEmptyText}`);
      assert.equal(imported.readerEmptyCtaText, "Tạo sách nói", `Expected short Vietnamese CTA label, got: ${imported.readerEmptyCtaText}`);
      assert.equal(imported.readerEmptyNestedButtons, 0, "Untranslated empty CTA must never nest a light-DOM <button> inside <sakuga-button>");
      assert.equal(imported.readerEmptyShadowButtons, 1, "Untranslated empty CTA must render exactly 1 native shadow <button>");
      assert.equal(imported.readerEmptyCtaFont.split(",")[0].trim().replace(/^['"]|['"]$/g, ""), "Nunito");
      assert.equal(imported.readerEmptyCtaStyle, "italic");
      assert.equal(imported.readerEmptyCtaWeight, "800");
      assert.ok(imported.lastProject, "Selected project should be persisted in localStorage");
      assert.equal(imported.dockHidden, true, "Listening dock must stay hidden for newly imported silent project");
      assert.equal(imported.dockHeight, 0, "Hidden listening dock must take 0px height on silent project");
      assert.equal(imported.activeTileMarked, true, "Imported project must be highlighted as active in library rail");

      // Reload (F5) and confirm same project & chapters restore cleanly
      await session.reload();
      await session.waitFor(
        `document.getElementById("project-title").textContent.includes(${JSON.stringify(cfg.expectedTitle)}) && document.querySelectorAll("#chapter-list .chapter-item").length === 2`,
        { timeoutMs: 10000, label: "same project restored after reload" },
      );

      // ------------------------------------------------------------------
      // Journey 2: Dedicated Settings page (#settings / #settings/{ai,tts,overview}),
      //            tabs, safe AI save, direct-linked #settings/tts, reload, back/forward,
      //            return focus, no duplicate navigation, zero automatic writes
      // ------------------------------------------------------------------
      const SETTINGS_OPEN_EXPR = `(() => {
        const page = document.getElementById("settings-page");
        const studio = document.getElementById("studio");
        if (!page || page.hidden) return false;
        const r = page.getBoundingClientRect();
        return getComputedStyle(page).display !== "none"
          && r.width > 0
          && r.height > 0
          && (!studio || studio.hidden)
          && /^#settings(?:\\/(ai|tts|overview))?$/.test(window.location.hash || "");
      })()`;
      const SETTINGS_CLOSED_EXPR = `(() => {
        const page = document.getElementById("settings-page");
        const studio = document.getElementById("studio");
        return Boolean(page && page.hidden)
          && Boolean(!studio || !studio.hidden)
          && !(window.location.hash || "").startsWith("#settings");
      })()`;

      const beforeSettings = await session.evalJs(`(() => {
        window.__settingsWriteCalls = [];
        window.__delayedSettingsHeld = false;
        window.__delayedSettingsResolved = false;
        window.__releaseDelayedSettingsGet = null;
        window.__origSettingsFetch = window.fetch;
        let holdFirstSettingsGet = true;
        window.fetch = function(url, init) {
          const method = String((init && init.method) || "GET").toUpperCase();
          if (method !== "GET" && method !== "HEAD") {
            window.__settingsWriteCalls.push({ method, url: String(url) });
          }
          if (holdFirstSettingsGet && method === "GET" && String(url).startsWith("/api/settings")) {
            holdFirstSettingsGet = false;
            window.__delayedSettingsHeld = true;
            const args = arguments;
            return new Promise((resolve, reject) => {
              window.__releaseDelayedSettingsGet = () => {
                window.__origSettingsFetch.apply(this, args).then(
                  (resp) => {
                    window.__delayedSettingsResolved = true;
                    resolve(resp);
                  },
                  reject,
                );
              };
            });
          }
          return window.__origSettingsFetch.apply(this, arguments);
        };
        const openBtn = document.getElementById("open-setup-btn");
        openBtn.focus();
        const before = {
          historyLen: window.history.length,
          title: document.getElementById("project-title").textContent,
          chapters: document.querySelectorAll("#chapter-list .chapter-item").length,
          lang: document.documentElement.lang,
        };
        openBtn.click();
        return before;
      })()`);
      await session.waitFor(
        `${SETTINGS_OPEN_EXPR} && window.__delayedSettingsHeld === true`,
        {
          timeoutMs: 8000,
          label: "dedicated settings page opens while initial GET /api/settings is held",
        },
      );

      // Deterministic delayed initial GET /api/settings regression guard:
      // 1) Save is guarded until first snapshot arrives (disabled + submit emits 0 POST /api/settings)
      // 2) Pre-hydration AI draft + user-selected TTS tab + TTS engine survive first successful hydration
      const preHydrateState = await session.evalJs(`(() => {
        const saveBtn = document.getElementById("settings-save-btn");
        const saveDisabledBefore = Boolean(saveBtn.disabled);
        saveBtn.click();
        document.getElementById("settings-form").dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
        const setVal = (id, val) => {
          const el = document.getElementById(id);
          el.value = val;
          el.dispatchEvent(new Event("input", { bubbles: true }));
          el.dispatchEvent(new Event("change", { bubbles: true }));
        };
        setVal("settings-model", "pre-hydrate-draft-model");
        document.getElementById("settings-tab-tts").click();
        setVal("settings-tts-engine", "kokoro");
        return {
          saveDisabledBefore,
          writesWhileLoading: window.__settingsWriteCalls.slice(),
          ttsSelectedBefore: document.getElementById("settings-tab-tts").getAttribute("aria-selected") === "true",
          ttsPanelVisibleBefore: !document.getElementById("settings-panel-tts").hidden,
          hashBeforeRelease: window.location.hash,
          modelBeforeRelease: document.getElementById("settings-model").value,
          engineBeforeRelease: document.getElementById("settings-tts-engine").value,
        };
      })()`);
      assert.equal(preHydrateState.saveDisabledBefore, true, "Save button must be disabled before initial Settings snapshot arrives");
      assert.deepEqual(preHydrateState.writesWhileLoading, [], "Submitting Settings before initial snapshot must emit zero writes");
      assert.equal(preHydrateState.ttsSelectedBefore, true, "User must be able to switch to TTS tab while initial GET is pending");
      assert.equal(preHydrateState.ttsPanelVisibleBefore, true);
      assert.equal(preHydrateState.hashBeforeRelease, "#settings/tts");
      assert.equal(preHydrateState.modelBeforeRelease, "pre-hydrate-draft-model");
      assert.equal(preHydrateState.engineBeforeRelease, "kokoro");

      // Release held initial GET /api/settings and verify all pre-hydration edits survive first hydration
      await session.evalJs(`window.__releaseDelayedSettingsGet(); true`);
      await session.waitFor(
        `window.__delayedSettingsResolved === true && !document.getElementById("settings-save-btn").disabled && document.querySelectorAll("#setup-components li").length >= 3`,
        {
          timeoutMs: 8000,
          label: "delayed initial GET /api/settings resolves and unlocks Save",
        },
      );
      const postHydrateState = await session.evalJs(`({
        ttsSelectedAfter: document.getElementById("settings-tab-tts").getAttribute("aria-selected") === "true",
        ttsPanelVisibleAfter: !document.getElementById("settings-panel-tts").hidden,
        hashAfter: window.location.hash,
        modelAfter: document.getElementById("settings-model").value,
        engineAfter: document.getElementById("settings-tts-engine").value,
        saveDisabledAfter: Boolean(document.getElementById("settings-save-btn").disabled),
        writesAfterHydrate: window.__settingsWriteCalls.slice(),
      })`);
      assert.equal(postHydrateState.ttsSelectedAfter, true, "User-selected TTS tab must survive delayed initial GET hydration");
      assert.equal(postHydrateState.ttsPanelVisibleAfter, true, "TTS panel must remain visible after delayed initial GET hydration");
      assert.equal(postHydrateState.hashAfter, "#settings/tts", "Route hash #settings/tts must survive delayed initial GET hydration");
      assert.equal(postHydrateState.modelAfter, "pre-hydrate-draft-model", "AI draft edited while loading must survive delayed initial GET hydration");
      assert.equal(postHydrateState.engineAfter, "kokoro", "User-selected TTS engine must survive delayed initial GET hydration");
      assert.equal(postHydrateState.saveDisabledAfter, false, "Save button must unlock after initial snapshot hydrates");
      assert.deepEqual(postHydrateState.writesAfterHydrate, [], "Delayed initial GET hydration must trigger zero automatic writes");

      // Close without saving and reopen -> discarded unsaved drafts must reset cleanly on next open
      await session.evalJs(`document.getElementById("setup-close-btn").click()`);
      await session.waitFor(
        `${SETTINGS_CLOSED_EXPR} && document.activeElement?.id === "open-setup-btn"`,
        { timeoutMs: 5000, label: "closing Settings after delayed-GET check returns to Studio and restores focus" },
      );
      const histAfterClose = await session.evalJs(`(() => {
        const h = window.history.length;
        document.getElementById("open-setup-btn").click();
        return h;
      })()`);
      await session.waitFor(
        `${SETTINGS_OPEN_EXPR} && !document.getElementById("settings-save-btn").disabled`,
        {
          timeoutMs: 8000,
          label: "reopened dedicated settings page hydrates cleanly",
        },
      );
      assert.equal(histAfterClose, beforeSettings.historyLen + 1, "First open must have pushed exactly 1 history entry");
      assert.notEqual(
        await session.evalJs(`document.getElementById("settings-model").value`),
        "pre-hydrate-draft-model",
        "Closing without saving and reopening must not leak discarded pre-hydration AI draft",
      );

      const settingsSemantic = await session.evalJs(`(() => {
        const page = document.getElementById("settings-page");
        const studio = document.getElementById("studio");
        const closeBtn = document.getElementById("setup-close-btn");
        const pr = page.getBoundingClientRect();
        const sr = studio ? studio.getBoundingClientRect() : { width: 0, height: 0 };
        const tabbableInStudio = studio
          ? Array.from(studio.querySelectorAll('a[href],button,input,select,textarea,[tabindex]:not([tabindex="-1"])'))
            .filter((el) => el.getClientRects().length > 0 && !el.disabled)
            .length
          : 0;
        return {
          legacyDialogAbsent: !document.getElementById("setup-dialog"),
          pageNotDialog: page.tagName !== "DIALOG",
          outsideStudio: !studio || !studio.contains(page),
          fullPage: pr.width >= window.innerWidth - 2 && pr.height >= window.innerHeight - 2,
          studioHidden: !studio || (studio.hidden && sr.width === 0 && sr.height === 0),
          tabbableInStudio,
          hasCloseControl: Boolean(closeBtn && page.contains(closeBtn) && (closeBtn.tagName === "BUTTON" || closeBtn.tagName === "A")),
          toastOnBody: document.getElementById("toast-banner")?.parentElement === document.body,
          hash: window.location.hash,
          historyLen: window.history.length,
          docOverflow: document.documentElement.scrollWidth - window.innerWidth,
          pageOverflow: page.scrollWidth - page.clientWidth,
          writes: window.__settingsWriteCalls.slice(),
        };
      })()`);
      assert.equal(settingsSemantic.legacyDialogAbsent, true, "Legacy #setup-dialog must be removed");
      assert.equal(settingsSemantic.pageNotDialog, true, "#settings-page must not be a <dialog>");
      assert.equal(settingsSemantic.outsideStudio, true, "#settings-page must live outside #studio");
      assert.equal(settingsSemantic.fullPage, true, "#settings-page must fill viewport as a dedicated page");
      assert.equal(settingsSemantic.studioHidden, true, "#studio must be hidden while Settings page is open");
      assert.equal(settingsSemantic.tabbableInStudio, 0, "Background #studio controls must not be tabbable while Settings page is open");
      assert.equal(settingsSemantic.hasCloseControl, true, "#setup-close-btn must exist inside #settings-page");
      assert.equal(settingsSemantic.toastOnBody, true, "Toast must remain on document.body on Settings page");
      assert.match(settingsSemantic.hash, /^#settings(?:\/(ai|tts|overview))?$/);
      assert.equal(settingsSemantic.historyLen, beforeSettings.historyLen + 1, "Reopening Settings after Back must not duplicate history entries");
      assert.ok(settingsSemantic.docOverflow <= 1, `Desktop Settings document overflow: ${settingsSemantic.docOverflow}px`);
      assert.ok(settingsSemantic.pageOverflow <= 2, `Desktop Settings page overflow: ${settingsSemantic.pageOverflow}px`);
      assert.deepEqual(settingsSemantic.writes, [], "Opening Settings page must trigger zero automatic writes");

      const tabsOk = await session.evalJs(`(() => {
        const checkTab = (tabId, panelId, expectedHash) => {
          const histBefore = window.history.length;
          document.getElementById(tabId).click();
          const tab = document.getElementById(tabId);
          const panel = document.getElementById(panelId);
          const hash1 = window.location.hash;
          // Clicking the same tab again must never create duplicate history entries
          tab.click();
          return {
            active: tab.getAttribute("aria-selected") === "true" && !panel.hidden,
            hashOk: hash1 === expectedHash || hash1 === "#settings",
            noDupHistory: window.history.length === histBefore,
          };
        };
        const tts = checkTab("settings-tab-tts", "settings-panel-tts", "#settings/tts");
        const overview = checkTab("settings-tab-overview", "settings-panel-overview", "#settings/overview");
        const overviewHasReadiness = document.querySelectorAll("#setup-components li").length >= 3
          && Boolean(document.getElementById("usage-totals").textContent.trim());
        const ai = checkTab("settings-tab-ai", "settings-panel-ai", "#settings/ai");
        return { ai, tts, overview, overviewHasReadiness, writes: window.__settingsWriteCalls.slice() };
      })()`);
      assert.equal(tabsOk.ai.active, true, "AI settings tab must open");
      assert.equal(tabsOk.ai.hashOk, true, "AI settings tab must sync route hash");
      assert.equal(tabsOk.ai.noDupHistory, true, "Switching to AI tab must not push duplicate history entries");
      assert.equal(tabsOk.tts.active, true, "TTS & FFmpeg settings tab must open");
      assert.equal(tabsOk.tts.hashOk, true, "TTS settings tab must sync route hash");
      assert.equal(tabsOk.tts.noDupHistory, true, "Switching to TTS tab must not push duplicate history entries");
      assert.equal(tabsOk.overview.active, true, "Overview & Token tab must open");
      assert.equal(tabsOk.overview.hashOk, true, "Overview settings tab must sync route hash");
      assert.equal(tabsOk.overview.noDupHistory, true, "Switching to Overview tab must not push duplicate history entries");
      assert.equal(tabsOk.overviewHasReadiness, true, "Overview tab must render readiness items and token totals");
      assert.deepEqual(tabsOk.writes, [], "Switching Settings tabs must trigger zero automatic writes");

      // Edit safe non-secret AI options via Sakuga form controls
      await session.evalJs(`(() => {
        if (window.__origSettingsFetch) {
          window.fetch = window.__origSettingsFetch;
          delete window.__origSettingsFetch;
        }
        const setVal = (id, val) => {
          const el = document.getElementById(id);
          el.value = val;
          el.dispatchEvent(new Event("input", { bubbles: true }));
          el.dispatchEvent(new Event("change", { bubbles: true }));
        };
        if (document.getElementById("settings-api-key").value !== "" || document.getElementById("settings-clear-api-key").checked) {
          throw new Error("Expected empty api_key and unchecked clear_api_key");
        }
        setVal("settings-base-url", ${JSON.stringify(cfg.aiBaseUrl)});
        setVal("settings-model", ${JSON.stringify(cfg.aiModel)});
        document.getElementById("settings-ai-advanced").open = true;
        setVal("settings-mode", "json_schema");
        setVal("settings-reasoning", "high");
        setVal("settings-concurrency", "2");
        const alsoGlobal = document.getElementById("settings-also-global");
        if (alsoGlobal && !document.getElementById("settings-also-global-wrap").hidden) {
          alsoGlobal.checked = true;
          alsoGlobal.dispatchEvent(new Event("change", { bubbles: true }));
        }
        document.getElementById("settings-save-btn").click();
      })()`);

      await session.waitFor(
        `document.getElementById("settings-save-status").textContent.includes("Đã lưu cài đặt.") && document.getElementById("toast-banner").parentElement === document.body`,
        { timeoutMs: 8000, label: "settings saved confirmation with toast on body" },
      );

      await session.evalJs(`document.getElementById("setup-close-btn").click()`);
      await session.waitFor(SETTINGS_CLOSED_EXPR, {
        timeoutMs: 5000,
        label: "settings page closes back to Studio",
      });
      const returnedFromSave = await session.evalJs(`({
        activeId: document.activeElement?.id || "",
        title: document.getElementById("project-title").textContent,
        chapters: document.querySelectorAll("#chapter-list .chapter-item").length,
        lang: document.documentElement.lang,
      })`);
      assert.equal(returnedFromSave.activeId, "open-setup-btn", "Closing Settings page must return focus to opener");
      assert.equal(returnedFromSave.title, beforeSettings.title, "Returning from Settings must preserve active project");
      assert.equal(returnedFromSave.chapters, beforeSettings.chapters, "Returning from Settings must preserve chapters");
      assert.equal(returnedFromSave.lang, beforeSettings.lang, "Returning from Settings must preserve UI language");

      // Direct-linked #settings/tts + reload persistence + zero automatic writes
      await session.navigate(cfg.baseUrl + "/#settings/tts");
      await session.waitFor(
        `${SETTINGS_OPEN_EXPR} && window.location.hash === "#settings/tts" && document.getElementById("settings-tab-tts").getAttribute("aria-selected") === "true" && !document.getElementById("settings-panel-tts").hidden && document.getElementById("settings-model").value === ${JSON.stringify(cfg.aiModel)}`,
        { timeoutMs: 10000, label: "direct-linked #settings/tts opens TTS tab with hydrated settings" },
      );
      await session.reload();
      await session.waitFor(
        `${SETTINGS_OPEN_EXPR} && window.location.hash === "#settings/tts" && document.getElementById("settings-tab-tts").getAttribute("aria-selected") === "true" && !document.getElementById("settings-panel-tts").hidden && document.getElementById("settings-model").value === ${JSON.stringify(cfg.aiModel)}`,
        { timeoutMs: 10000, label: "reload on #settings/tts keeps TTS tab open with persisted settings" },
      );
      const persistedSettings = await session.evalJs(`({
        baseUrl: document.getElementById("settings-base-url").value,
        model: document.getElementById("settings-model").value,
        mode: document.getElementById("settings-mode").value,
        reasoning: document.getElementById("settings-reasoning").value,
        concurrency: document.getElementById("settings-concurrency").value,
        apiKey: document.getElementById("settings-api-key").value,
        clearKey: document.getElementById("settings-clear-api-key").checked,
      })`);
      assert.equal(persistedSettings.baseUrl, cfg.aiBaseUrl);
      assert.equal(persistedSettings.model, cfg.aiModel);
      assert.equal(persistedSettings.mode, "json_schema");
      assert.equal(persistedSettings.reasoning, "high");
      assert.equal(persistedSettings.concurrency, "2");
      assert.equal(persistedSettings.apiKey, "");
      assert.equal(persistedSettings.clearKey, false);

      // Leave direct-linked Settings -> Studio, then test Back/Forward + return focus + zero writes
      await session.evalJs(`document.getElementById("setup-close-btn").click()`);
      await session.waitFor(
        `${SETTINGS_CLOSED_EXPR} && document.getElementById("project-title").textContent.includes(${JSON.stringify(cfg.expectedTitle)})`,
        { timeoutMs: 10000, label: "back from direct-linked #settings/tts restores Studio and project" },
      );

      await session.evalJs(`(() => {
        window.__navWriteCalls = [];
        window.__navSettingsLoaded = false;
        window.__origNavFetch = window.fetch;
        window.fetch = function(url, init) {
          const method = String((init && init.method) || "GET").toUpperCase();
          if (method !== "GET" && method !== "HEAD") {
            window.__navWriteCalls.push({ method, url: String(url) });
          }
          const p = window.__origNavFetch.apply(this, arguments);
          if (String(url).startsWith("/api/settings")) {
            p.finally(() => { setTimeout(() => { window.__navSettingsLoaded = true; }, 0); });
          }
          return p;
        };
        const btn = document.getElementById("open-setup-btn");
        btn.focus();
        btn.click();
      })()`);
      await session.waitFor(
        `${SETTINGS_OPEN_EXPR} && window.__navSettingsLoaded`,
        { timeoutMs: 8000, label: "re-enter settings and hydrate for back/forward test" },
      );
      await session.evalJs(`document.getElementById("settings-tab-tts").click()`);
      await session.waitFor(`window.location.hash === "#settings/tts"`, { timeoutMs: 5000, label: "route updated to #settings/tts" });

      await session.evalJs(`window.history.back()`);
      await session.waitFor(SETTINGS_CLOSED_EXPR, { timeoutMs: 6000, label: "browser Back exits Settings to Studio" });
      assert.equal(
        await session.evalJs(`document.activeElement?.id || ""`),
        "open-setup-btn",
        "Browser Back from Settings must return focus to opener",
      );

      await session.evalJs(`window.history.forward()`);
      await session.waitFor(
        `${SETTINGS_OPEN_EXPR} && window.location.hash === "#settings/tts" && !document.getElementById("settings-panel-tts").hidden`,
        { timeoutMs: 6000, label: "browser Forward re-enters #settings/tts" },
      );

      await session.evalJs(`document.getElementById("setup-close-btn").click()`);
      await session.waitFor(SETTINGS_CLOSED_EXPR, { timeoutMs: 5000, label: "settings page closes after back/forward check" });
      const navWrites = await session.evalJs(`(() => {
        const w = window.__navWriteCalls.slice();
        if (window.__origNavFetch) {
          window.fetch = window.__origNavFetch;
          delete window.__origNavFetch;
        }
        return w;
      })()`);
      assert.deepEqual(navWrites, [], "Settings open/tab/back/forward/close flow must trigger zero automatic writes");

      // ------------------------------------------------------------------
      // Journey 3: Auto OFF single-step (Bắt đầu -> Phase 1 -> Tiếp tục -> Phase 2) -> Auto ON finish Phases 3-5 -> Read-only cards, Active Voices & Local MP3 Folder
      // ------------------------------------------------------------------
      const initialOutputState = await session.evalJs(`(() => ({
        primaryLabel: document.getElementById("primary-action-label")?.textContent.trim() || "",
        primaryDisabled: Boolean(document.getElementById("primary-action-btn")?.disabled),
        autoChecked: Boolean(document.getElementById("phase-auto-toggle")?.checked),
        isAutoFn: typeof window.isPhaseAutoEnabled === "function" ? window.isPhaseAutoEnabled() : null,
        folderDisabled: Boolean(document.getElementById("open-audio-folder-btn")?.disabled),
        exportRemoved: !document.getElementById("export-output-btn") && !document.getElementById("export-output-sk"),
      }))()`);
      assert.equal(initialOutputState.primaryLabel, "Bắt đầu", "Studio primary button must start as Bắt đầu");
      assert.equal(initialOutputState.primaryDisabled, false);
      assert.equal(initialOutputState.autoChecked, true, "Auto switch must default ON");
      assert.equal(initialOutputState.isAutoFn, true, "isPhaseAutoEnabled() must default true");
      assert.equal(initialOutputState.folderDisabled, true, "Local MP3 folder button must start disabled before audio exists");
      assert.equal(initialOutputState.exportRemoved, true, "Export Final Output button must be removed from Studio");

      // Toggle Auto OFF via real <sakuga-toggle> shadow input (must emit 0 POSTs, keep Bắt đầu ready, and show no redundant mode-summary/header copy)
      const toggleOffCheck = await session.evalJs(`(() => {
        const origFetch = window.fetch;
        let postCalls = 0;
        window.fetch = function(url, init) {
          if (init && String(init.method || "GET").toUpperCase() === "POST") postCalls += 1;
          return origFetch.apply(this, arguments);
        };
        const toggle = document.getElementById("phase-auto-toggle");
        toggle.shadowRoot.querySelector("input").click();
        window.fetch = origFetch;
        const primaryBtn = document.getElementById("primary-action-btn");
        const folderBtn = document.getElementById("open-audio-folder-btn");
        const outputActions = document.querySelector("#output-pane .output-actions");
        const visibleActionsText = (outputActions?.innerText || "").trim();
        const describedBy = primaryBtn?.getAttribute("aria-describedby") || null;
        return {
          postCalls,
          autoChecked: Boolean(toggle.checked),
          isAutoFn: window.isPhaseAutoEnabled(),
          headingRemoved: !document.getElementById("output-action-heading") && !document.querySelector(".output-action-header"),
          descRemoved: !document.getElementById("output-action-desc"),
          visibleActionsText,
          describedBy,
          statusBoxHidden: Boolean(document.getElementById("job-status-box")?.hidden),
          primaryTitle: primaryBtn?.title || "",
          folderAriaLabel: folderBtn?.getAttribute("aria-label") || "",
        };
      })()`);
      assert.equal(toggleOffCheck.postCalls, 0, "Toggling Auto OFF must never trigger POST");
      assert.equal(toggleOffCheck.autoChecked, false);
      assert.equal(toggleOffCheck.isAutoFn, false);
      assert.equal(toggleOffCheck.headingRemoved, true, "Dedicated output header must be removed");
      assert.equal(toggleOffCheck.descRemoved, true, "Redundant mode-summary element must be removed");
      assert.equal(toggleOffCheck.visibleActionsText.includes("Xuất sách nói"), false, `Old heading must not be visible: ${toggleOffCheck.visibleActionsText}`);
      assert.equal(toggleOffCheck.visibleActionsText.includes("Đã bật chế độ tự động"), false, `Old Auto ON summary must not be visible: ${toggleOffCheck.visibleActionsText}`);
      assert.equal(toggleOffCheck.visibleActionsText.includes("Đã tắt chế độ tự động"), false, `Old Auto OFF summary must not be visible: ${toggleOffCheck.visibleActionsText}`);
      assert.equal(toggleOffCheck.statusBoxHidden, true, "Status box must remain hidden at rest");
      assert.equal(toggleOffCheck.describedBy, null, "Primary button must not have dangling aria-describedby at rest");
      assert.ok(toggleOffCheck.primaryTitle.includes("Đã tắt chế độ tự động"), `Expected Auto OFF tooltip on primary button, got: ${toggleOffCheck.primaryTitle}`);
      assert.ok(toggleOffCheck.folderAriaLabel.includes("MP3"), `Expected native accessible name on folder button, got: ${toggleOffCheck.folderAriaLabel}`);

      await session.evalJs(`(() => {
        window.__completionFxObserved = false;
        const origObserve = window.StoryAudiobookFX.observeProjectDetail;
        window.StoryAudiobookFX.observeProjectDetail = function(...args) {
          const fired = origObserve.apply(this, args);
          if (fired) window.__completionFxObserved = true;
          return fired;
        };
      })()`);

      // Click Bắt đầu with Auto OFF -> opens consent for single phase 1 (analyze)
      await session.evalJs(`document.getElementById("primary-action-btn").click()`);
      await session.waitFor(`Boolean(document.getElementById("consent-dialog")?.open)`, {
        timeoutMs: 8000,
        label: "AI consent dialog opens for Auto OFF single phase",
      });

      const consentShown = await session.evalJs(`({
        projectName: document.getElementById("consent-project-name").textContent.trim(),
        phase: document.getElementById("consent-phase").textContent.trim(),
        endpoint: document.getElementById("consent-endpoint").textContent.trim(),
        model: document.getElementById("consent-model").textContent.trim(),
      })`);
      assert.equal(consentShown.projectName, cfg.expectedTitle);
      assert.ok(consentShown.phase.includes("Phân tích"), `Expected single-phase analyze in consent dialog, got: ${consentShown.phase}`);
      assert.equal(consentShown.endpoint, cfg.aiBaseUrl);
      assert.equal(consentShown.model, cfg.aiModel);

      await session.evalJs(`document.getElementById("consent-confirm-btn").click()`);
      await session.waitFor(`!document.getElementById("consent-dialog").open`, {
        timeoutMs: 8000,
        label: "consent dialog closes after confirmation",
      });

      // Wait for Phase 1 ONLY to complete (Phase 2 must remain pending; tab stays on analyze; primary label becomes Tiếp tục)
      await session.waitFor(
        `(() => {
          const strip = document.getElementById("phase-strip");
          const tabs = strip?.shadowRoot ? Array.from(strip.shadowRoot.querySelectorAll('button[role="tab"]')) : [];
          const label = document.getElementById("primary-action-label")?.textContent.trim() || "";
          return tabs.length === 5 && tabs[0].dataset.status === "done" && tabs[1].dataset.status !== "done" && tabs[1].dataset.status !== "running" && label === "Tiếp tục";
        })()`,
        { timeoutMs: 12000, label: "Auto OFF completes Phase 1 only and updates button to Tiếp tục" },
      );

      const afterStep1 = await session.evalJs(`(() => {
        const strip = document.getElementById("phase-strip");
        const tabs = Array.from(strip.shadowRoot.querySelectorAll('button[role="tab"]'));
        return {
          selectedIndex: strip.selected,
          statuses: tabs.map((t) => t.dataset.status),
          primaryLabel: document.getElementById("primary-action-label").textContent.trim(),
          primaryDisabled: Boolean(document.getElementById("primary-action-btn").disabled),
        };
      })()`);
      assert.equal(afterStep1.selectedIndex, 0, "After Phase 1 completes under Auto OFF, selected tab stays on Phase 1 for review");
      assert.equal(afterStep1.statuses[0], "done");
      assert.equal(afterStep1.statuses[1], "pending");
      assert.equal(afterStep1.primaryLabel, "Tiếp tục");
      assert.equal(afterStep1.primaryDisabled, false);

      // Click Tiếp tục (still Auto OFF) -> advances to Phase 2 (translate) and runs Phase 2 ONLY
      await session.evalJs(`document.getElementById("primary-action-btn").click()`);
      await session.waitFor(
        `(() => {
          const strip = document.getElementById("phase-strip");
          const tabs = strip?.shadowRoot ? Array.from(strip.shadowRoot.querySelectorAll('button[role="tab"]')) : [];
          const cards = document.querySelectorAll("#reader-cards .reader-card").length;
          return tabs.length === 5 && tabs[1].dataset.status === "done" && tabs[2].dataset.status !== "done" && tabs[2].dataset.status !== "running" && cards >= 2;
        })()`,
        { timeoutMs: 12000, label: "Auto OFF Tiếp tục completes Phase 2 only and renders translated cards" },
      );

      const afterStep2 = await session.evalJs(`(() => {
        const strip = document.getElementById("phase-strip");
        const tabs = Array.from(strip.shadowRoot.querySelectorAll('button[role="tab"]'));
        return {
          selectedIndex: strip.selected,
          statuses: tabs.map((t) => t.dataset.status),
          primaryLabel: document.getElementById("primary-action-label").textContent.trim(),
        };
      })()`);
      assert.equal(afterStep2.selectedIndex, 1, "Pressing Tiếp tục must advance tab to Phase 2 and keep it there for review");
      assert.equal(afterStep2.statuses[1], "done");
      assert.equal(afterStep2.statuses[2], "pending");
      assert.equal(afterStep2.primaryLabel, "Tiếp tục");

      // Toggle Auto back ON (0 POSTs) and click Tiếp tục -> finishes Phases 3, 4, 5 automatically
      await session.evalJs(`(() => {
        const toggle = document.getElementById("phase-auto-toggle");
        toggle.shadowRoot.querySelector("input").click();
      })()`);
      assert.equal(await session.evalJs(`window.isPhaseAutoEnabled()`), true);
      await session.evalJs(`document.getElementById("primary-action-btn").click()`);

      // Wait for all 5 phases to complete, Active Voices populated, primary button disabled as Đã hoàn tất, and local MP3 folder enabled
      await session.waitFor(
        `(() => {
          const strip = document.getElementById("phase-strip");
          const tabs = strip?.shadowRoot ? Array.from(strip.shadowRoot.querySelectorAll('button[role="tab"]')) : [];
          const allFiveDone = strip?.tagName === "SAKUGA-TABS" && tabs.length === 5 && tabs.every((t) => t.dataset.status === "done");
          const cards = document.querySelectorAll("#reader-cards .reader-card").length;
          const assignedVoices = Array.from(document.querySelectorAll("#voice-list .voice-action-btn"))
            .filter((button) => button.textContent.trim() === "Đổi giọng").length;
          const folderReady = !document.getElementById("open-audio-folder-btn")?.disabled;
          const primaryLabel = document.getElementById("primary-action-label")?.textContent.trim() || "";
          const primaryDisabled = Boolean(document.getElementById("primary-action-btn")?.disabled);
          return allFiveDone && cards >= 2 && assignedVoices >= 2 && folderReady && primaryLabel === "Đã hoàn tất" && primaryDisabled;
        })()`,
        { timeoutMs: 18000, label: "5-phase Studio pipeline completes with read-only cards, Active Voices, Đã hoàn tất, and local MP3 folder" },
      );

      // Click local MP3 folder button -> calls injected backend opener safely and shows success toast
      await session.evalJs(`document.getElementById("open-audio-folder-btn").click()`);
      await session.waitFor(
        `document.getElementById("toast-banner").getAttribute("tone") === "success" && (document.getElementById("toast-banner").textContent || document.getElementById("toast-banner").shadowRoot?.textContent || "").includes("MP3")`,
        { timeoutMs: 8000, label: "open-audio-folder button succeeds with toast" },
      );

      const phaseTabsJourney = await session.evalJs(`(() => {
        const strip = document.getElementById("phase-strip");
        const tabs = Array.from(strip.shadowRoot.querySelectorAll('button[role="tab"]'));
        const origFetch = window.fetch;
        let postCalls = 0;
        window.fetch = function(url, init) {
          if (init && String(init.method || "GET").toUpperCase() === "POST") postCalls += 1;
          return origFetch.apply(this, arguments);
        };
        const events = [];
        const onChange = (e) => events.push(e.detail);
        strip.addEventListener("change", onChange);
        const initialValue = strip.value;
        tabs[0].click();
        const afterClick0 = {
          value: strip.value,
          visiblePanels: Array.from(document.querySelectorAll("#phase-panels .phase-panel")).filter((p) => !p.hidden).map((p) => p.dataset.phase),
        };
        tabs[4].click();
        const afterClick4 = {
          value: strip.value,
          visiblePanels: Array.from(document.querySelectorAll("#phase-panels .phase-panel")).filter((p) => !p.hidden).map((p) => p.dataset.phase),
        };
        strip.removeEventListener("change", onChange);
        window.fetch = origFetch;
        const dock = document.getElementById("listening-dock");
        return {
          initialValue,
          afterClick0,
          afterClick4,
          events,
          postCalls,
          phaseDialogRemoved: !document.getElementById("phase-dialog") && !document.getElementById("open-phase-dialog-btn"),
          dockVisible: Boolean(dock && !dock.hidden && dock.getBoundingClientRect().height > 60),
          consentOpen: Boolean(document.getElementById("consent-dialog")?.open),
        };
      })()`);
      assert.equal(phaseTabsJourney.postCalls, 0, "Activating phase tabs must never trigger POST requests");
      assert.equal(phaseTabsJourney.consentOpen, false, "Activating phase tabs must never open consent dialog");
      assert.deepEqual(phaseTabsJourney.afterClick0.visiblePanels, ["analyze"]);
      assert.deepEqual(phaseTabsJourney.afterClick4.visiblePanels, ["merge_export"]);
      assert.equal(phaseTabsJourney.phaseDialogRemoved, true, "Obsolete 5-phase dialog and header trigger must be removed");
      assert.equal(phaseTabsJourney.dockVisible, true, "Listening dock must appear once playable chapter audio is ready");

      const studioAfterRun = await session.evalJs(`(() => {
        const cards = Array.from(document.querySelectorAll("#reader-cards .reader-card"));
        return {
          cardCount: cards.length,
          hasTextarea: document.querySelectorAll("#reader-cards textarea, #reader-cards input[type='text']").length,
          narratorPills: document.querySelectorAll("#reader-cards .narrator-pill").length,
          readerAvatars: document.querySelectorAll("#reader-cards .avatar-circle").length,
          cardHeaders: cards.map((card) => {
            const playBtn = card.querySelector(".card-play-btn");
            return {
              headText: card.querySelector(".reader-card-head")?.textContent.trim() || "",
              speakerText: card.querySelector(".speaker-pill-text")?.textContent.trim() || "",
              playBtnCount: card.querySelectorAll(".card-play-btn").length,
              playAriaLabel: playBtn?.getAttribute("aria-label") || "",
              playDisabled: Boolean(playBtn?.disabled),
            };
          }),
          voicesHeading: document.getElementById("voices-heading")?.textContent.trim() || "",
          voiceRows: Array.from(document.querySelectorAll("#voice-list .voice-row")).map((row) => ({
            role: row.dataset.role || "",
            name: row.querySelector(".voice-name")?.textContent.trim() || "",
            assigned: row.querySelector(".voice-assigned")?.textContent.trim() || "",
            desc: row.querySelector(".voice-desc")?.textContent.trim() || "",
            actionText: row.querySelector("button")?.textContent.trim() || "",
            actionAria: row.querySelector("button")?.getAttribute("aria-label") || "",
            hasAvatar: Boolean(row.querySelector(".avatar-circle svg.avatar-svg")),
          })),
          completionFxObserved: Boolean(window.__completionFxObserved),
          firstCardTop: cards[0]?.getBoundingClientRect().top || 0,
        };
      })()`);
      assert.ok(studioAfterRun.cardCount >= 2, `Expected >= 2 read-only cards, got ${studioAfterRun.cardCount}`);
      assert.equal(studioAfterRun.hasTextarea, 0, "Reader cards MUST be strictly read-only (0 textareas/inputs)");
      assert.equal(studioAfterRun.narratorPills, 0, "Reader cards must not render duplicate Narrator badges");
      assert.equal(studioAfterRun.readerAvatars, 0, "Reader cards must omit per-line avatars");
      assert.deepEqual(
        studioAfterRun.cardHeaders.map((h) => h.speakerText),
        ["Người kể chuyện", "Kiyotaka Ayanokoji"],
        `Expected name-only speaker labels without voice traits: ${JSON.stringify(studioAfterRun.cardHeaders)}`,
      );
      assert.deepEqual(
        studioAfterRun.cardHeaders.map((h) => h.headText),
        ["Người kể chuyện", "Kiyotaka Ayanokoji"],
        `Expected whole card headers to show only speaker names: ${JSON.stringify(studioAfterRun.cardHeaders)}`,
      );
      for (const [idx, h] of studioAfterRun.cardHeaders.entries()) {
        assert.equal(h.playBtnCount, 1, `Card #${idx} must keep its independent play button`);
        assert.equal(h.playAriaLabel, `Phát câu ${idx + 1}`, `Card #${idx} play button must keep its aria-label`);
        assert.equal(h.playDisabled, false, `Card #${idx} play button must be enabled when audio/cues exist`);
      }
      assert.ok(
        studioAfterRun.voicesHeading.startsWith("Giọng đọc") && !studioAfterRun.voicesHeading.includes("Active Voices"),
        `Expected localized voices heading, got: ${studioAfterRun.voicesHeading}`,
      );
      const narratorVoiceRow = studioAfterRun.voiceRows.find((r) => r.role === "narrator");
      const heroVoiceRow = studioAfterRun.voiceRows.find((r) => r.name.includes("Kiyotaka"));
      assert.ok(narratorVoiceRow, `Expected narrator row in voices sidebar: ${JSON.stringify(studioAfterRun.voiceRows)}`);
      assert.ok(heroVoiceRow, `Expected Kiyotaka in voices sidebar: ${JSON.stringify(studioAfterRun.voiceRows)}`);
      assert.equal(narratorVoiceRow.hasAvatar, true, "Voices sidebar must retain narrator avatar");
      assert.equal(heroVoiceRow.hasAvatar, true, "Voices sidebar must retain character avatar");
      assert.equal(narratorVoiceRow.actionText, "Đổi giọng", "Assigned narrator must show Đổi giọng action");
      assert.equal(heroVoiceRow.actionText, "Đổi giọng", "Assigned character must show Đổi giọng action instead of Active");
      assert.ok(narratorVoiceRow.assigned && narratorVoiceRow.assigned !== "Chưa gán giọng", `Expected assigned narrator voice label: ${JSON.stringify(narratorVoiceRow)}`);
      assert.ok(heroVoiceRow.assigned && heroVoiceRow.assigned !== "Chưa gán giọng", `Expected assigned hero voice label: ${JSON.stringify(heroVoiceRow)}`);
      assert.ok(narratorVoiceRow.actionAria.includes("Đổi giọng cho"), `Expected accessible narrator action label: ${JSON.stringify(narratorVoiceRow)}`);
      assert.ok(heroVoiceRow.actionAria.includes("Đổi giọng cho"), `Expected accessible hero action label: ${JSON.stringify(heroVoiceRow)}`);
      assert.ok(
        heroVoiceRow.desc.includes("Calm / Detached"),
        `Expected voices sidebar to separately show character voice trait: ${JSON.stringify(heroVoiceRow)}`,
      );
      assert.equal(studioAfterRun.completionFxObserved, true, "Completion VFX should fire after observing active -> Phase 5 completed");

      await assertTranslatedReaderLayout(session, "desktop-1440");

      await session.captureScreenshot("studio-4col-complete");

      // ------------------------------------------------------------------
      // Journey 4: Real MP3 Playback, Seek, ±15s, Playback Speed, Auto Scroll & Downloads
      // ------------------------------------------------------------------
      await session.evalJs(`(() => {
        const audio = document.getElementById("audio-player");
        window.__audioEvents = { playing: 0, seeked: 0, error: null };
        audio.addEventListener("playing", () => { window.__audioEvents.playing += 1; });
        audio.addEventListener("seeked", () => { window.__audioEvents.seeked += 1; });
        audio.addEventListener("error", () => { window.__audioEvents.error = audio.error ? audio.error.code : "unknown"; });
        document.getElementById("play-pause-btn").click();
      })()`);

      await session.waitFor(`window.__audioEvents.playing >= 1`, {
        timeoutMs: 10000,
        label: "real MP3 audio playing event",
      });

      // Seek via #seek-range + Playback Speed + Auto Scroll
      await session.evalJs(`(() => {
        const range = document.getElementById("seek-range");
        range.value = "500";
        range.dispatchEvent(new Event("input", { bubbles: true }));
        range.dispatchEvent(new Event("change", { bubbles: true }));

        const speed = document.getElementById("playback-speed-select");
        speed.value = "1.5";
        speed.dispatchEvent(new Event("change", { bubbles: true }));

        const auto = document.getElementById("auto-scroll-select");
        auto.value = "off";
        auto.dispatchEvent(new Event("change", { bubbles: true }));
        auto.value = "on";
        auto.dispatchEvent(new Event("change", { bubbles: true }));
      })()`);

      await session.waitFor(`window.__audioEvents.seeked >= 1`, {
        timeoutMs: 8000,
        label: "real audio seeked event via waveform seek-range",
      });

      const playerChecks = await session.evalJs(`(() => {
        const audio = document.getElementById("audio-player");
        const st = window.StoryAudiobookPlayer.getState();
        const cur = audio.currentTime;
        audio.pause();
        return {
          error: window.__audioEvents.error,
          currentTime: cur,
          duration: audio.duration,
          playbackRate: audio.playbackRate,
          autoScroll: st.autoScroll,
          chapterHref: document.getElementById("player-download-link").getAttribute("href"),
          folderBtnDisabled: Boolean(document.getElementById("open-audio-folder-btn")?.disabled),
        };
      })()`);
      assert.equal(playerChecks.error, null, `Audio playback error: ${playerChecks.error}`);
      assert.ok(playerChecks.currentTime >= 1.0, `Expected seeked currentTime >= 1.0, got ${playerChecks.currentTime}`);
      assert.equal(playerChecks.playbackRate, 1.5, "Playback Speed select must update audio.playbackRate to 1.5");
      assert.equal(playerChecks.autoScroll, true, "Auto Scroll select must toggle back to true");
      assert.equal(playerChecks.folderBtnDisabled, false, "Local MP3 folder button must remain enabled after playback");

      // Settings page round-trip preserves active project, reader cards, phase tab, language, and loaded audio player state
      const beforeAudioSettings = await session.evalJs(`(() => {
        window.__audioSettingsWrites = [];
        window.__origAudioSettingsFetch = window.fetch;
        window.fetch = function(url, init) {
          const method = String((init && init.method) || "GET").toUpperCase();
          if (method !== "GET" && method !== "HEAD") {
            window.__audioSettingsWrites.push({ method, url: String(url) });
          }
          return window.__origAudioSettingsFetch.apply(this, arguments);
        };
        const audio = document.getElementById("audio-player");
        const snap = {
          title: document.getElementById("project-title").textContent,
          readerCards: document.querySelectorAll("#reader-cards .reader-card").length,
          phaseSelected: document.getElementById("phase-strip")?.selected,
          lang: document.documentElement.lang,
          audioSrc: audio.currentSrc || audio.src,
          playbackRate: audio.playbackRate,
          currentTime: audio.currentTime,
          dockHidden: Boolean(document.getElementById("listening-dock").hidden),
        };
        const btn = document.getElementById("open-setup-btn");
        btn.focus();
        btn.click();
        return snap;
      })()`);
      await session.waitFor(SETTINGS_OPEN_EXPR, {
        timeoutMs: 6000,
        label: "settings page opens while audio track is loaded",
      });
      await session.evalJs(`document.getElementById("setup-close-btn").click()`);
      await session.waitFor(SETTINGS_CLOSED_EXPR, {
        timeoutMs: 6000,
        label: "settings page closes back to Studio with audio intact",
      });
      const afterAudioSettings = await session.evalJs(`(() => {
        const writes = window.__audioSettingsWrites.slice();
        if (window.__origAudioSettingsFetch) {
          window.fetch = window.__origAudioSettingsFetch;
          delete window.__origAudioSettingsFetch;
        }
        const audio = document.getElementById("audio-player");
        return {
          title: document.getElementById("project-title").textContent,
          readerCards: document.querySelectorAll("#reader-cards .reader-card").length,
          phaseSelected: document.getElementById("phase-strip")?.selected,
          lang: document.documentElement.lang,
          audioSrc: audio.currentSrc || audio.src,
          playbackRate: audio.playbackRate,
          currentTime: audio.currentTime,
          dockHidden: Boolean(document.getElementById("listening-dock").hidden),
          activeId: document.activeElement?.id || "",
          writes,
        };
      })()`);
      assert.equal(afterAudioSettings.title, beforeAudioSettings.title, "Settings round-trip must preserve project title");
      assert.equal(afterAudioSettings.readerCards, beforeAudioSettings.readerCards, "Settings round-trip must preserve reader cards");
      assert.equal(afterAudioSettings.phaseSelected, beforeAudioSettings.phaseSelected, "Settings round-trip must preserve active phase tab");
      assert.equal(afterAudioSettings.lang, beforeAudioSettings.lang, "Settings round-trip must preserve UI language");
      assert.equal(afterAudioSettings.audioSrc, beforeAudioSettings.audioSrc, "Settings round-trip must preserve loaded audio track");
      assert.equal(afterAudioSettings.playbackRate, beforeAudioSettings.playbackRate, "Settings round-trip must preserve audio playbackRate");
      assert.ok(afterAudioSettings.currentTime >= 1.0, `Settings round-trip must preserve audio position >= 1.0s, got ${afterAudioSettings.currentTime}`);
      assert.equal(afterAudioSettings.dockHidden, false, "Listening dock must remain visible after returning from Settings");
      assert.equal(afterAudioSettings.activeId, "open-setup-btn", "Settings round-trip must return focus to opener");
      assert.deepEqual(afterAudioSettings.writes, [], "Settings round-trip with audio loaded must trigger zero automatic writes");

      // Verify exact SHA-256 of both chapter MP3 download and visible keyboard-operated merged MP3 download link
      const mergedLinkMeta = await session.evalJs(`(() => {
        const link = document.getElementById("download-merged-link");
        const r = link ? link.getBoundingClientRect() : { width: 0, height: 0 };
        return {
          exists: Boolean(link),
          hidden: Boolean(!link || link.hidden || link.closest("[hidden]")),
          width: r.width,
          height: r.height,
          href: link?.getAttribute("href") || "",
          text: link?.textContent?.trim() || "",
          ariaLabel: link?.getAttribute("aria-label") || "",
          hasDownloadAttr: Boolean(link && link.hasAttribute("download")),
        };
      })()`);
      assert.equal(mergedLinkMeta.exists, true, "Final merged MP3 download link must exist");
      assert.equal(mergedLinkMeta.hidden, false, "Final merged MP3 download link must be visible once merge completes");
      assert.ok(mergedLinkMeta.width > 0 && mergedLinkMeta.height > 0, "Final merged MP3 download link must have non-zero geometry");
      assert.ok(mergedLinkMeta.href.includes("/audio/merged"), `Expected merged download href, got ${mergedLinkMeta.href}`);
      assert.ok(mergedLinkMeta.href.includes("download=1"), `Expected download=1 on merged href, got ${mergedLinkMeta.href}`);
      assert.ok(mergedLinkMeta.href.includes("run=") && mergedLinkMeta.href.includes("rev="), `Expected pinned run/rev on merged href, got ${mergedLinkMeta.href}`);
      assert.equal(mergedLinkMeta.hasDownloadAttr, true, "Final merged MP3 link must carry download attribute");
      assert.ok(mergedLinkMeta.text.includes("MP3"), `Expected descriptive merged download label, got ${mergedLinkMeta.text}`);

      const downloadDir = mkdtempSync(join(tmpdir(), "story-e2e-dl-"));
      try {
        await enableBrowserDownloads(session, downloadDir);
        const beforeMergedNames = new Set(readdirSync(downloadDir));
        await session.evalJs(`document.getElementById("download-merged-link").focus()`);
        await dispatchKey(session, { key: "Enter", code: "Enter", keyCode: 13 });
        const realMergedDl = await waitForDownloadedFile(downloadDir, beforeMergedNames, { timeoutMs: 10000 });
        assert.equal(realMergedDl.byteLength, cfg.expectedMergedBytes, "Real browser merged download byte length mismatch");
        assert.equal(realMergedDl.sha256, cfg.expectedMergedSha256, "Real browser merged download SHA-256 mismatch");
        assert.ok(realMergedDl.filename.toLowerCase().endsWith(".mp3"), `Expected .mp3 downloaded filename, got ${realMergedDl.filename}`);
      } finally {
        rmSync(downloadDir, { recursive: true, force: true });
      }

      const dlVerify = await session.evalJs(`(async () => {
        const check = async (href) => {
          const resp = await fetch(href, { credentials: "same-origin" });
          const buf = await resp.arrayBuffer();
          const digestBuf = await crypto.subtle.digest("SHA-256", buf);
          const sha256 = Array.from(new Uint8Array(digestBuf)).map((b) => b.toString(16).padStart(2, "0")).join("");
          return {
            status: resp.status,
            contentType: resp.headers.get("content-type") || "",
            contentDisposition: resp.headers.get("content-disposition") || "",
            byteLength: buf.byteLength,
            sha256,
          };
        };
        return {
          chapter: await check(document.getElementById("player-download-link").getAttribute("href")),
          merged: await check(document.getElementById("download-merged-link").getAttribute("href")),
        };
      })()`);
      assert.equal(dlVerify.chapter.status, 200);
      assert.ok(dlVerify.chapter.contentDisposition.toLowerCase().includes("attachment"));
      assert.equal(dlVerify.chapter.byteLength, cfg.expectedChapter1Bytes);
      assert.equal(dlVerify.chapter.sha256, cfg.expectedChapter1Sha256);
      assert.equal(dlVerify.merged.status, 200);
      assert.ok(dlVerify.merged.contentDisposition.toLowerCase().includes("attachment"));
      assert.equal(dlVerify.merged.byteLength, cfg.expectedMergedBytes);
      assert.equal(dlVerify.merged.sha256, cfg.expectedMergedSha256);

      // Assign & lock alternative voice for Kiyotaka via #voice-dialog (and verify clean invalidation of Phase 4 audio)
      await session.evalJs(`(() => {
        const rows = Array.from(document.querySelectorAll("#voice-list .voice-row"));
        const heroRow = rows.find((r) => r.textContent.includes("Kiyotaka"));
        if (!heroRow) throw new Error("Kiyotaka voice row missing");
        heroRow.querySelector("button").click();
      })()`);
      await session.waitFor(`Boolean(document.getElementById("voice-dialog")?.open)`, {
        timeoutMs: 5000,
        label: "voice dialog opens",
      });
      const singleVoiceDialogMeta = await session.evalJs(`({
        lockFieldHidden: Boolean(document.getElementById("voice-dialog-lock-field")?.hidden),
        cancelText: document.getElementById("voice-dialog-cancel-btn")?.textContent?.trim() || "",
        saveText: document.getElementById("voice-dialog-save-btn")?.textContent?.trim() || "",
      })`);
      assert.equal(singleVoiceDialogMeta.lockFieldHidden, false, "Single-volume project must keep lock toggle visible");
      assert.equal(singleVoiceDialogMeta.cancelText, "Hủy");
      assert.equal(singleVoiceDialogMeta.saveText, "Lưu giọng");
      await session.evalJs(`(() => {
        const sel = document.getElementById("voice-dialog-select");
        sel.value = ${JSON.stringify(cfg.altVoiceId)};
        sel.dispatchEvent(new Event("change", { bubbles: true }));
        const lock = document.getElementById("voice-dialog-lock");
        lock.checked = true;
        lock.dispatchEvent(new Event("change", { bubbles: true }));
        document.getElementById("voice-dialog-save-btn").click();
      })()`);
      await session.waitFor(
        `!document.getElementById("voice-dialog").open && document.getElementById("toast-banner").getAttribute("tone") === "success"`,
        { timeoutMs: 8000, label: "voice dialog saves assignment and lock" },
      );
      assert.ok(
        await session.evalJs(`document.activeElement?.closest("#voice-list .voice-row")?.textContent.includes("Kiyotaka")`),
        "Saving returns keyboard focus to the same voice after the list refreshes",
      );
      await session.waitFor(
        `document.getElementById("listening-dock").hidden === true && document.getElementById("listening-dock").getBoundingClientRect().height === 0 && document.getElementById("download-merged-link").hidden === true && !document.getElementById("download-merged-link").hasAttribute("href")`,
        { timeoutMs: 8000, label: "listening dock and merged download link hide when voice change makes audio stale" },
      );

      // ------------------------------------------------------------------
      // Journey 5: Import 2nd EPUB -> distinctive active library rail, hidden dock on silent project,
      //            re-click active reloads fresh data preserving chapter/scroll/focus, switch back to primary
      // ------------------------------------------------------------------
      await session.evalJs(`document.getElementById("create-project-btn").click()`);
      await session.waitFor(`Boolean(document.getElementById("create-dialog")?.open)`, {
        timeoutMs: 5000,
        label: "create dialog opens for 2nd project",
      });
      await session.setFileInput("#import-file-input", [cfg.epub2Path]);
      await session.waitFor(
        `Boolean(document.getElementById("project-import-dialog")?.open) && !document.getElementById("project-import-submit-btn")?.disabled`,
        { timeoutMs: 10000, label: "import preview dialog opens for 2nd project" },
      );
      await session.evalJs(`document.getElementById("project-import-submit-btn").click()`);
      await session.waitFor(
        `!document.getElementById("project-import-dialog").open
          && document.querySelectorAll("#project-list .rail-project-tile").length === 2
          && document.getElementById("project-title").textContent.includes(${JSON.stringify(cfg.expectedTitle2)})
          && !document.getElementById("voices-empty").hidden`,
        { timeoutMs: 10000, label: "second project and its empty voice list have loaded" },
      );

      const railVisualCheck = await session.evalJs(`(() => {
        const tiles = Array.from(document.querySelectorAll("#project-list .rail-project-tile"));
        const active = tiles.find((t) => t.getAttribute("aria-selected") === "true");
        const inactive = tiles.find((t) => t.getAttribute("aria-selected") !== "true");
        const dock = document.getElementById("listening-dock");
        return {
          count: tiles.length,
          activeTitle: active?.dataset.projectTitle || "",
          inactiveTitle: inactive?.dataset.projectTitle || "",
          activeHasClass: Boolean(active?.classList.contains("is-active")),
          inactiveHasClass: Boolean(inactive?.classList.contains("is-active")),
          activeBg: active ? getComputedStyle(active).backgroundColor : "",
          inactiveBg: inactive ? getComputedStyle(inactive).backgroundColor : "",
          activeBorder: active ? getComputedStyle(active).borderColor : "",
          inactiveBorder: inactive ? getComputedStyle(inactive).borderColor : "",
          dockHidden: Boolean(dock?.hidden),
          dockHeight: dock ? dock.getBoundingClientRect().height : -1,
          menuRemoved: !document.getElementById("project-actions-btn")
            && !document.getElementById("project-menu-panel")
            && !document.getElementById("delete-project-btn")
            && !document.getElementById("delete-dialog")
            && !document.getElementById("refresh-project-btn"),
        };
      })()`);
      assert.equal(railVisualCheck.count, 2);
      assert.ok(railVisualCheck.activeTitle.includes(cfg.expectedTitle2));
      assert.equal(railVisualCheck.activeHasClass, true);
      assert.equal(railVisualCheck.inactiveHasClass, false);
      assert.notEqual(railVisualCheck.activeBg, railVisualCheck.inactiveBg, "Active project tile must have distinct background vs inactive tile");
      assert.equal(railVisualCheck.dockHidden, true, "Listening dock must be hidden on silent 2nd project");
      assert.equal(railVisualCheck.dockHeight, 0, "Hidden listening dock must reserve 0px height");
      assert.equal(railVisualCheck.menuRemoved, true, "Removed header menu and delete dialog must remain absent");

      // Re-click active 2nd project tile -> issues fresh GET /api/projects/{id} and preserves keyboard focus
      await session.evalJs(`(() => {
        window.__activeReloadUrls = [];
        window.__origReloadFetch = window.fetch;
        window.fetch = function(url, init) {
          if (!init || String(init.method || "GET").toUpperCase() === "GET") {
            window.__activeReloadUrls.push(String(url));
          }
          return window.__origReloadFetch.apply(this, arguments);
        };
        const activeTile = document.querySelector('#project-list .rail-project-tile[aria-selected="true"]');
        activeTile.focus();
        activeTile.click();
      })()`);
      await session.waitFor(
        `window.__activeReloadUrls.some((u) => /^\\/api\\/projects\\/[^/]+(\\?|$)/.test(u)) && window.__activeReloadUrls.includes("/api/projects")`,
        { timeoutMs: 8000, label: "re-clicking active library tile issues fresh project detail and library GET requests" },
      );
      const afterActiveReload = await session.evalJs(`(() => {
        window.fetch = window.__origReloadFetch;
        const activeTile = document.querySelector('#project-list .rail-project-tile[aria-selected="true"]');
        return {
          stillActive: Boolean(activeTile && activeTile.dataset.projectTitle.includes(${JSON.stringify(cfg.expectedTitle2)})),
          focusPreserved: document.activeElement === activeTile,
          urls: window.__activeReloadUrls,
        };
      })()`);
      assert.equal(afterActiveReload.stillActive, true, "Re-clicking active tile must keep same project open");
      assert.equal(afterActiveReload.focusPreserved, true, "Re-clicking active tile must preserve keyboard focus on active tile");

      // Switch back to primary project via leftmost library rail, select Chapter 2, and re-click active to verify chapter & scroll preservation
      await session.evalJs(`(() => {
        const tiles = Array.from(document.querySelectorAll("#project-list .rail-project-tile"));
        const primaryTile = tiles.find((t) => (t.dataset.projectTitle || "").includes(${JSON.stringify(cfg.expectedTitle)}));
        if (!primaryTile) throw new Error("Primary project tile not found");
        primaryTile.click();
      })()`);
      await session.waitFor(
        `document.getElementById("project-title").textContent.includes(${JSON.stringify(cfg.expectedTitle)}) && document.querySelectorAll("#reader-cards .reader-card").length >= 2`,
        { timeoutMs: 10000, label: "primary project restored by clicking its library rail tile" },
      );

      // Select Chapter 2 on primary project and re-click active primary tile -> Chapter 2 must stay selected and fresh GET must fire!
      await session.evalJs(`document.querySelectorAll("#chapter-list .chapter-item")[1].click()`);
      await session.waitFor(
        `document.getElementById("project-title").textContent.includes("Chương 2") && document.querySelectorAll("#reader-cards .reader-card").length >= 2`,
        { timeoutMs: 8000, label: "Chapter 2 selected on primary project" },
      );
      await session.evalJs(`(() => {
        window.__primaryReloadUrls = [];
        window.__origPrimaryFetch = window.fetch;
        window.fetch = function(url, init) {
          if (!init || String(init.method || "GET").toUpperCase() === "GET") {
            window.__primaryReloadUrls.push(String(url));
          }
          return window.__origPrimaryFetch.apply(this, arguments);
        };
        const scroll = document.getElementById("reader-scroll");
        scroll.scrollTop = Math.min(40, Math.max(0, scroll.scrollHeight - scroll.clientHeight));
        window.__savedScrollTop = scroll.scrollTop;
        document.querySelector('#project-list .rail-project-tile[aria-selected="true"]').click();
      })()`);
      await session.waitFor(
        `window.__primaryReloadUrls.some((u) => /^\\/api\\/projects\\/[^/]+\\/chapters\\/\\d+\\/reader/.test(u))`,
        { timeoutMs: 8000, label: "re-click active primary tile reloads reader data" },
      );
      const afterPrimaryReload = await session.evalJs(`(() => {
        window.fetch = window.__origPrimaryFetch;
        return {
          title: document.getElementById("project-title").textContent,
          scrollTop: document.getElementById("reader-scroll").scrollTop,
          savedScrollTop: window.__savedScrollTop,
        };
      })()`);
      assert.ok(afterPrimaryReload.title.includes("Chương 2"), `Re-click active must preserve selected chapter, got: ${afterPrimaryReload.title}`);
      assert.ok(
        Math.abs(afterPrimaryReload.scrollTop - afterPrimaryReload.savedScrollTop) <= 2,
        `Re-click active must preserve scrollTop (${afterPrimaryReload.savedScrollTop} -> ${afterPrimaryReload.scrollTop})`,
      );
      // Return to Chapter 1 before responsive layout checks
      await session.evalJs(`document.querySelectorAll("#chapter-list .chapter-item")[0].click()`);
      await session.waitFor(
        `document.getElementById("project-title").textContent.includes("Chương 1") && document.querySelectorAll("#reader-cards .reader-card").length >= 2`,
        { timeoutMs: 8000, label: "Chapter 1 restored before responsive checks" },
      );

      // Verify self-hosted Nunito (normal + italic) and IBM Plex Mono really loaded and resolve across main UI, reader, and Shadow DOM controls.
      const typographyAudit = await session.evalJs(`(async () => {
        await document.fonts.ready;
        const pick = (el) => {
          if (!el) return null;
          const cs = getComputedStyle(el);
          return {
            fontFamily: cs.fontFamily,
            fontStyle: cs.fontStyle,
            fontWeight: cs.fontWeight,
            fontVariantNumeric: cs.fontVariantNumeric,
          };
        };
        const phaseTabs = Array.from(document.querySelector("#phase-strip")?.shadowRoot?.querySelectorAll('button[role="tab"]') || []);
        const activeTab = phaseTabs.find((b) => b.getAttribute("aria-selected") === "true") || phaseTabs[0] || null;
        const inactiveTab = phaseTabs.find((b) => b.getAttribute("aria-selected") !== "true") || null;
        const primaryBtnHost = document.getElementById("primary-action-btn");
        const primaryBtnShadow = primaryBtnHost?.shadowRoot?.querySelector("button") || null;
        const primaryLabel = document.getElementById("primary-action-label");
        const voiceCancelShadow = document.querySelector("#voice-dialog-cancel-btn")?.shadowRoot?.querySelector("button") || null;
        const voiceSaveShadow = document.querySelector("#voice-dialog-save-btn")?.shadowRoot?.querySelector("button") || null;
        const progressLabel = document.querySelector("#phase-progress")?.shadowRoot?.querySelector(".pct") || null;
        const toastRoot = document.querySelector("#toast-banner")?.shadowRoot || null;
        const toastBox = toastRoot?.querySelector(".toast") || null;
        const toastMsg = toastRoot?.querySelector(".msg") || null;
        const toastClose = toastRoot?.querySelector(".x") || null;
        const readerCardText = document.querySelector("#reader-cards .reader-card-text") || document.querySelector("#reader-cards .reader-card");
        const loadedFaces = Array.from(document.fonts)
          .filter((f) => f.status === "loaded")
          .map((f) => ({ family: f.family.replace(/^['"]|['"]$/g, ""), style: f.style, weight: f.weight }));
        return {
          loadedFaces,
          body: pick(document.body),
          projectTitle: pick(document.getElementById("project-title")),
          readerCardText: pick(readerCardText),
          activeTab: pick(activeTab),
          inactiveTab: pick(inactiveTab),
          primaryBtnShadow: pick(primaryBtnShadow),
          primaryLabel: pick(primaryLabel),
          voiceCancelShadow: pick(voiceCancelShadow),
          voiceSaveShadow: pick(voiceSaveShadow),
          progressLabel: pick(progressLabel),
          toastBox: pick(toastBox),
          toastMsg: pick(toastMsg),
          toastClose: pick(toastClose),
          playerTime: pick(document.getElementById("player-time")),
          monoEndpoint: pick(document.getElementById("consent-endpoint")),
          monoCmd: pick(document.getElementById("settings-ffmpeg-cmd")),
        };
      })()`);
      const assertStartsWithFamily = (sample, expected, label) => {
        assert.ok(sample && typeof sample.fontFamily === "string", `Missing computed style for ${label}`);
        const first = sample.fontFamily.split(",")[0].trim().replace(/^['"]|['"]$/g, "");
        assert.equal(first, expected, `${label} must resolve first to ${expected}, got ${sample.fontFamily}`);
      };
      assertStartsWithFamily(typographyAudit.body, "Nunito", "body");
      assertStartsWithFamily(typographyAudit.projectTitle, "Nunito", "#project-title");
      assertStartsWithFamily(typographyAudit.readerCardText, "Nunito", "reader card text");
      assertStartsWithFamily(typographyAudit.activeTab, "Nunito", "phase-strip active tab");
      assertStartsWithFamily(typographyAudit.inactiveTab, "Nunito", "phase-strip inactive tab");
      assert.equal(typographyAudit.activeTab.fontWeight, "800");
      assert.equal(typographyAudit.inactiveTab.fontWeight, "600");
      assertStartsWithFamily(typographyAudit.primaryBtnShadow, "Nunito", "primary sakuga-button shadow");
      assert.equal(typographyAudit.primaryBtnShadow.fontStyle, "italic");
      assert.equal(typographyAudit.primaryBtnShadow.fontWeight, "800");
      assertStartsWithFamily(typographyAudit.primaryLabel, "Nunito", "slotted #primary-action-label");
      assert.equal(typographyAudit.primaryLabel.fontStyle, "italic");
      assert.equal(typographyAudit.primaryLabel.fontWeight, "800");
      assertStartsWithFamily(typographyAudit.voiceCancelShadow, "Nunito", "voice-dialog cancel shadow button");
      assertStartsWithFamily(typographyAudit.voiceSaveShadow, "Nunito", "voice-dialog save shadow button");
      assert.equal(typographyAudit.voiceSaveShadow.fontStyle, "italic");
      assert.equal(typographyAudit.voiceSaveShadow.fontWeight, "800");
      assertStartsWithFamily(typographyAudit.progressLabel, "Nunito", "phase-progress shadow label");
      assert.equal(typographyAudit.progressLabel.fontStyle, "italic");
      assert.equal(typographyAudit.progressLabel.fontWeight, "900");
      assertStartsWithFamily(typographyAudit.toastBox, "Nunito", "toast shadow box");
      assertStartsWithFamily(typographyAudit.toastMsg, "Nunito", "toast shadow message");
      assertStartsWithFamily(typographyAudit.toastClose, "Nunito", "toast shadow close");
      assertStartsWithFamily(typographyAudit.playerTime, "Nunito", "#player-time clock");
      assert.ok(typographyAudit.playerTime.fontVariantNumeric.includes("tabular-nums"), `#player-time must keep tabular-nums, got ${typographyAudit.playerTime.fontVariantNumeric}`);
      assertStartsWithFamily(typographyAudit.monoEndpoint, "IBM Plex Mono", "#consent-endpoint .mono-data");
      assertStartsWithFamily(typographyAudit.monoCmd, "IBM Plex Mono", "#settings-ffmpeg-cmd .mono-code");
      assert.ok(
        typographyAudit.loadedFaces.some((f) => f.family === "Nunito" && f.style === "normal"),
        `Expected loaded Nunito normal face in document.fonts, got ${JSON.stringify(typographyAudit.loadedFaces)}`,
      );
      assert.ok(
        typographyAudit.loadedFaces.some((f) => f.family === "Nunito" && f.style === "italic"),
        `Expected loaded Nunito italic face in document.fonts, got ${JSON.stringify(typographyAudit.loadedFaces)}`,
      );
      assert.ok(
        typographyAudit.loadedFaces.some((f) => f.family === "IBM Plex Mono" && f.style === "normal"),
        `Expected loaded IBM Plex Mono face in document.fonts, got ${JSON.stringify(typographyAudit.loadedFaces)}`,
      );

      // Verify both NFC and NFD Vietnamese diacritics render 100% in custom Nunito (normal + italic) and IBM Plex Mono (zero system fallback).
      await session.send("DOM.enable");
      await session.send("CSS.enable");
      const viSentence = "Ở Huế, những chuyến đò chở Nguyễn Thuỷ qua bến cũ. Ắ ằ ễ ệ ỡ ự ỳ đ ₫";
      for (const [family, face] of [
        ["Nunito", '500 18px "Nunito"'],
        ["Nunito", 'italic 800 18px "Nunito"'],
        ["IBM Plex Mono", '400 18px "IBM Plex Mono"'],
      ]) {
        for (const form of ["NFC", "NFD"]) {
          const textVal = viSentence.normalize(form);
          await session.evalJs(`document.fonts.load(${JSON.stringify(face)}, ${JSON.stringify(textVal)}).then(() => true)`);
          await session.evalJs(`(() => {
            let el = document.getElementById("e2e-vi-font-probe");
            if (!el) {
              el = document.createElement("span");
              el.id = "e2e-vi-font-probe";
              document.body.appendChild(el);
            }
            el.style.position = "fixed";
            el.style.top = "8px";
            el.style.left = "8px";
            el.style.font = ${JSON.stringify(face)};
            el.textContent = ${JSON.stringify(textVal)};
            return el.offsetWidth;
          })()`);
          await session.send("DOM.getDocument", { depth: -1, pierce: true });
          const evalNode = await session.send("Runtime.evaluate", { expression: `document.getElementById("e2e-vi-font-probe")` });
          const described = await session.send("DOM.describeNode", { objectId: evalNode.result.objectId });
          const pushed = await session.send("DOM.pushNodesByBackendIdsToFrontend", { backendNodeIds: [described.node.backendNodeId] });
          const { fonts } = await session.send("CSS.getPlatformFontsForNode", { nodeId: pushed.nodeIds[0] });
          assert.ok(
            fonts.length > 0 && fonts.every((f) => f.isCustomFont && f.familyName.includes(family)),
            `${face} ${form} must render 100% in custom ${family}, got ${JSON.stringify(fonts)}`,
          );
        }
      }
      await session.evalJs(`document.getElementById("e2e-vi-font-probe")?.remove(); true`);

      // ------------------------------------------------------------------
      // Journey 6: Wide 1920x1080 reader layout + Responsive 960x600 & 390x844
      // ------------------------------------------------------------------
      await session.waitFor(
        `document.querySelectorAll("#reader-cards .reader-card").length >= 2`,
        { timeoutMs: 8000, label: "primary project translated cards restored before responsive checks" },
      );

      await session.setViewport({ width: 1920, height: 1080, deviceScaleFactor: 1, mobile: false });
      await session.waitFor(`window.innerWidth === 1920`, { timeoutMs: 5000, label: "wide 1920x1080 viewport active" });
      await assertTranslatedReaderLayout(session, "wide-1920", { bounded: true });

      await session.setViewport({ width: 960, height: 600, deviceScaleFactor: 1, mobile: false });
      await session.waitFor(
        `window.innerWidth === 960 && document.getElementById("output-toggle-btn").getBoundingClientRect().width > 0`,
        { timeoutMs: 5000, label: "tablet 960x600 layout active" },
      );
      await assertTranslatedReaderLayout(session, "tablet-960", { fills: true });
      const tabletCheck = await session.evalJs(`({
        overflow: document.documentElement.scrollWidth - window.innerWidth,
        drawerClosed: !document.getElementById("output-pane").classList.contains("is-drawer-open"),
      })`);
      assert.ok(tabletCheck.overflow <= 1, `Tablet 960px horizontal overflow: ${tabletCheck.overflow}px`);
      assert.equal(tabletCheck.drawerClosed, true);

      await assertDrawerKeyboardContainment(session, {
        openerId: "output-toggle-btn",
        drawerId: "output-pane",
        label: "tablet-960-output-drawer",
      });
      await dispatchKey(session, { key: "Escape", code: "Escape", keyCode: 27 });
      await session.waitFor(
        `!document.getElementById("output-pane").classList.contains("is-drawer-open") && document.activeElement?.id === "output-toggle-btn" && !document.getElementById("reader-pane").inert`,
        { timeoutMs: 4000, label: "tablet output drawer closes on Escape, clears inert, and restores focus" },
      );

      // Mobile 390x844
      await session.setViewport({ width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
      await session.waitFor(
        `window.innerWidth === 390 && document.getElementById("rail-toggle-btn").getBoundingClientRect().width > 0`,
        { timeoutMs: 5000, label: "mobile 390x844 layout active" },
      );
      await assertTranslatedReaderLayout(session, "mobile-390", { fills: true });
      const mobileInitial = await session.evalJs(`({
        overflow: document.documentElement.scrollWidth - window.innerWidth,
        railVisible: document.getElementById("rail-toggle-btn").getBoundingClientRect().height > 0,
        outputVisible: document.getElementById("mobile-output-btn").getBoundingClientRect().height > 0,
        setupVisible: document.getElementById("mobile-setup-btn").getBoundingClientRect().height > 0,
      })`);
      assert.ok(mobileInitial.overflow <= 1, `Mobile 390px horizontal overflow: ${mobileInitial.overflow}px`);
      assert.equal(mobileInitial.railVisible, true);
      assert.equal(mobileInitial.outputVisible, true);
      assert.equal(mobileInitial.setupVisible, true);

      await assertDrawerKeyboardContainment(session, {
        openerId: "rail-toggle-btn",
        drawerId: "library-drawer",
        label: "mobile-390-library-drawer",
      });
      const mobileRailCheck = await session.evalJs(`(() => {
        const tiles = Array.from(document.querySelectorAll("#project-list .rail-project-tile"));
        const active = tiles.find((t) => t.getAttribute("aria-selected") === "true");
        const inactive = tiles.find((t) => t.getAttribute("aria-selected") !== "true");
        return {
          activeVisible: Boolean(active && active.getBoundingClientRect().width > 0 && active.getBoundingClientRect().height > 0),
          activeDistinctBg: Boolean(active && inactive && getComputedStyle(active).backgroundColor !== getComputedStyle(inactive).backgroundColor),
        };
      })()`);
      assert.equal(mobileRailCheck.activeVisible, true, "Active project tile must be visible in mobile 390px library drawer");
      assert.equal(mobileRailCheck.activeDistinctBg, true, "Active project tile must remain visually distinct on phone 390px");
      await session.captureScreenshot("mobile-390-library-drawer");
      await assertProjectLongPress(session);
      await dispatchKey(session, { key: "Escape", code: "Escape", keyCode: 27 });
      await session.waitFor(
        `!document.getElementById("library-drawer").classList.contains("is-drawer-open") && document.activeElement?.id === "rail-toggle-btn" && !document.getElementById("reader-pane").inert`,
        { timeoutMs: 4000, label: "mobile library drawer closes on Escape, clears inert, and restores focus" },
      );

      async function assertCompactOutputControlsLayout(label) {
        const check = await session.evalJs(`(() => {
          const pane = document.getElementById("output-pane");
          const actions = pane?.querySelector(".output-actions");
          const controls = pane?.querySelector(".output-primary-controls");
          const primaryBtn = document.getElementById("primary-action-btn");
          const autoToggle = document.getElementById("phase-auto-toggle");
          const folderBtn = document.getElementById("open-audio-folder-btn");
          const pr = pane.getBoundingClientRect();
          const ar = actions.getBoundingClientRect();
          const cr = controls.getBoundingClientRect();
          const br = primaryBtn.getBoundingClientRect();
          const tr = autoToggle.getBoundingClientRect();
          const fr = folderBtn.getBoundingClientRect();
          const describedBy = primaryBtn.getAttribute("aria-describedby");
          const describedEl = describedBy ? document.getElementById(describedBy) : null;
          return {
            paneOverflow: actions.scrollWidth - actions.clientWidth,
            controlsTopOffset: cr.top - ar.top,
            primaryW: br.width,
            primaryH: br.height,
            toggleW: tr.width,
            folderW: fr.width,
            folderH: fr.height,
            folderRightOverflow: fr.right - pr.right,
            primaryRightOverflow: br.right - pr.right,
            toggleRightOverflow: tr.right - pr.right,
            sameRow: Math.abs((br.top + br.height / 2) - (fr.top + fr.height / 2)) <= 12 && Math.abs((tr.top + tr.height / 2) - (fr.top + fr.height / 2)) <= 12,
            noToggleFolderOverlap: fr.left >= tr.right - 1,
            folderAriaLabel: folderBtn.getAttribute("aria-label") || "",
            visibleActionsText: (actions.innerText || "").trim(),
            danglingDescribedBy: Boolean(describedBy && (!describedEl || describedEl.closest("[hidden]"))),
          };
        })()`);
        assert.ok(check.paneOverflow <= 1, `${label}: output actions horizontal overflow ${check.paneOverflow}px`);
        assert.ok(check.controlsTopOffset <= 18, `${label}: unexpected empty old header gap above controls (${check.controlsTopOffset}px)`);
        assert.ok(check.primaryW >= 80 && check.primaryH >= 36, `${label}: primary button box invalid (${check.primaryW}x${check.primaryH})`);
        assert.ok(check.toggleW >= 40 && check.folderW >= 28 && check.folderH >= 28, `${label}: toggle/folder box invalid`);
        assert.ok(check.primaryRightOverflow <= 1 && check.toggleRightOverflow <= 1 && check.folderRightOverflow <= 1, `${label}: output controls exceed pane right edge`);
        assert.equal(check.noToggleFolderOverlap, true, `${label}: Auto toggle and MP3 folder button must not overlap`);
        assert.equal(check.sameRow, true, `${label}: primary button, Auto toggle, and MP3 folder button should align compactly on one row`);
        assert.ok(check.folderAriaLabel.includes("MP3"), `${label}: MP3 folder button must retain native accessible name`);
        assert.equal(check.visibleActionsText.includes("Xuất sách nói"), false, `${label}: old header text must not appear`);
        assert.equal(check.visibleActionsText.includes("Auto bật"), false, `${label}: old mode summary must not appear`);
        assert.equal(check.danglingDescribedBy, false, `${label}: primary button must not have dangling aria-describedby`);
      }

      await assertDrawerKeyboardContainment(session, {
        openerId: "mobile-output-btn",
        drawerId: "output-pane",
        label: "mobile-390-output-drawer",
      });
      await assertCompactOutputControlsLayout("mobile-390-output-drawer");
      await dispatchKey(session, { key: "Escape", code: "Escape", keyCode: 27 });
      await session.waitFor(
        `!document.getElementById("output-pane").classList.contains("is-drawer-open") && document.activeElement?.id === "mobile-output-btn" && !document.getElementById("reader-pane").inert`,
        { timeoutMs: 4000, label: "mobile output drawer closes on Escape, clears inert, and restores focus" },
      );

      // Narrow mobile 320x568 output drawer compact alignment check
      await session.setViewport({ width: 320, height: 568, deviceScaleFactor: 2, mobile: true });
      await session.waitFor(`window.innerWidth === 320`, { timeoutMs: 5000, label: "mobile 320x568 viewport active" });
      await session.evalJs(`document.getElementById("mobile-output-btn").click()`);
      await session.waitFor(`document.getElementById("output-pane").classList.contains("is-drawer-open")`, {
        timeoutMs: 4000,
        label: "mobile 320 output drawer opens",
      });
      const narrow320Overflow = await session.evalJs(`document.documentElement.scrollWidth - window.innerWidth`);
      assert.ok(narrow320Overflow <= 1, `Mobile 320px horizontal overflow: ${narrow320Overflow}px`);
      await assertCompactOutputControlsLayout("mobile-320-output-drawer");
      await session.evalJs(`document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))`);
      await session.waitFor(
        `!document.getElementById("output-pane").classList.contains("is-drawer-open") && document.activeElement?.id === "mobile-output-btn"`,
        { timeoutMs: 4000, label: "mobile 320 output drawer closes on Escape and restores focus" },
      );

      // Narrow mobile 320x568 dedicated Settings page layout, overflow, background non-tabbable, and return focus
      await session.evalJs(`(() => {
        const btn = document.getElementById("mobile-setup-btn");
        btn.focus();
        btn.click();
      })()`);
      await session.waitFor(SETTINGS_OPEN_EXPR, {
        timeoutMs: 6000,
        label: "mobile 320 dedicated settings page opens",
      });
      const narrow320Settings = await session.evalJs(`(() => {
        const page = document.getElementById("settings-page");
        const studio = document.getElementById("studio");
        const closeBtn = document.getElementById("setup-close-btn");
        const pr = page.getBoundingClientRect();
        const cr = closeBtn ? closeBtn.getBoundingClientRect() : { width: 0, height: 0 };
        const tabbableInStudio = studio
          ? Array.from(studio.querySelectorAll('a[href],button,input,select,textarea,[tabindex]:not([tabindex="-1"])'))
            .filter((el) => el.getClientRects().length > 0 && !el.disabled)
            .length
          : 0;
        return {
          docOverflow: document.documentElement.scrollWidth - window.innerWidth,
          pageOverflow: page.scrollWidth - page.clientWidth,
          pageWidth: pr.width,
          vw: window.innerWidth,
          studioHidden: Boolean(!studio || studio.hidden),
          tabbableInStudio,
          closeVisible: cr.width > 0 && cr.height > 0,
        };
      })()`);
      assert.ok(narrow320Settings.docOverflow <= 1, `Mobile 320px Settings document overflow: ${narrow320Settings.docOverflow}px`);
      assert.ok(narrow320Settings.pageOverflow <= 2, `Mobile 320px Settings page overflow: ${narrow320Settings.pageOverflow}px`);
      assert.ok(narrow320Settings.pageWidth >= narrow320Settings.vw - 2, `Mobile 320px Settings page must span viewport (${narrow320Settings.pageWidth}/${narrow320Settings.vw})`);
      assert.equal(narrow320Settings.studioHidden, true, "Mobile 320px Settings must hide #studio");
      assert.equal(narrow320Settings.tabbableInStudio, 0, "Mobile 320px background #studio must not be tabbable");
      assert.equal(narrow320Settings.closeVisible, true, "Mobile 320px Settings back button must be visible");
      await session.evalJs(`document.getElementById("setup-close-btn").click()`);
      await session.waitFor(
        `${SETTINGS_CLOSED_EXPR} && document.activeElement?.id === "mobile-setup-btn"`,
        { timeoutMs: 5000, label: "mobile 320 settings page closes and restores focus to mobile-setup-btn" },
      );

      session.assertNoErrors("web-e2e");
    },
  );
}

runWebJourneys()
  .then(() => {
    console.log("WEB_E2E_JOURNEYS_OK");
  })
  .catch((err) => {
    console.error(err);
    process.exit(1);
  });
