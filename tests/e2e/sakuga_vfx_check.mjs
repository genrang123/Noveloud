// Real Chromium/Edge CDP regression check for Sakuga VFX & Sakuga Slider in 4-Column Light Studio:
// - Verifies unified Sakuga engine (window.SakugaFX === window.StoryAudiobookSakugaFX)
// - Verifies idle zero-canvas state & strict CSP `style-src 'self'` (0 inline <style>, 0 CSP/JS errors)
// - Captures actually painted non-transparent pixels on canvas.story-audiobook-sakuga-fx near #toast-banner
//   during a real requestAnimationFrame while import VFX is active, then verifies clean clear
// - Verifies playback VFX fires once on real `playing` and never repeats on pause/resume
// - Verifies <sakuga-slider> audio volume control inside #volume-popover via real CDP mouse, touch, keyboard,
//   native volumechange/mute sync, FormData association, and desktop (1280px) + mobile (390px) zero-overflow layout
// - Verifies prefers-reduced-motion: reduce creates zero canvases and zero effects while slider state still updates

import assert from "node:assert/strict";
import { withBrowserSession } from "./cdp_harness.mjs";

const [chromeBin, baseUrl, epubPath, artifactDir = ""] = process.argv.slice(2);

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function dispatchMouseDrag(session, x0, y0, x1, y1, beforeRelease) {
  await session.send("Input.dispatchMouseEvent", {
    type: "mouseMoved",
    x: x0,
    y: y0,
    button: "none",
    buttons: 0,
  });
  await session.send("Input.dispatchMouseEvent", {
    type: "mousePressed",
    x: x0,
    y: y0,
    button: "left",
    buttons: 1,
    clickCount: 1,
  });
  for (let i = 1; i <= 6; i += 1) {
    const t = i / 6;
    await sleep(10);
    await session.send("Input.dispatchMouseEvent", {
      type: "mouseMoved",
      x: x0 + (x1 - x0) * t,
      y: y0 + (y1 - y0) * t,
      button: "left",
      buttons: 1,
    });
  }
  await beforeRelease();
  await session.send("Input.dispatchMouseEvent", {
    type: "mouseReleased",
    x: x1,
    y: y1,
    button: "left",
    buttons: 0,
    clickCount: 1,
  });
}

async function dispatchTouchDrag(session, x0, y0, x1, y1, steps = 5, stepDelayMs = 14) {
  await session.send("Input.dispatchTouchEvent", {
    type: "touchStart",
    touchPoints: [{ x: Math.round(x0), y: Math.round(y0), id: 1, radiusX: 6, radiusY: 6, force: 1 }],
  });
  for (let i = 1; i <= steps; i += 1) {
    const t = i / steps;
    await sleep(stepDelayMs);
    await session.send("Input.dispatchTouchEvent", {
      type: "touchMove",
      touchPoints: [
        {
          x: Math.round(x0 + (x1 - x0) * t),
          y: Math.round(y0 + (y1 - y0) * t),
          id: 1,
          radiusX: 6,
          radiusY: 6,
          force: 1,
        },
      ],
    });
  }
  await sleep(stepDelayMs);
  await session.send("Input.dispatchTouchEvent", {
    type: "touchEnd",
    touchPoints: [],
  });
}

async function dispatchKey(session, key, code, keyCode) {
  await session.send("Input.dispatchKeyEvent", {
    type: "keyDown",
    key,
    code,
    windowsVirtualKeyCode: keyCode,
    nativeVirtualKeyCode: keyCode,
  });
  await session.send("Input.dispatchKeyEvent", {
    type: "keyUp",
    key,
    code,
    windowsVirtualKeyCode: keyCode,
    nativeVirtualKeyCode: keyCode,
  });
}

async function runSakugaCheck({ reducedMotion }) {
  const modeLabel = reducedMotion ? "sakuga-reduced-motion" : "sakuga-normal-motion";

  await withBrowserSession(
    {
      chromeBin,
      reducedMotion,
      artifactDir,
      sessionLabel: modeLabel,
    },
    async (session) => {
      await session.navigate(baseUrl);
      await session.waitFor(
        `Boolean(window.StoryAudiobookSakugaFX && window.SakugaFX && typeof window.SakugaFX.Base === 'function' && customElements.get('sakuga-slider') && document.querySelectorAll('#project-list button').length >= 1)`,
        { timeoutMs: 10000, label: "4-column Studio bootstrap with Sakuga engine and seeded project" },
      );

      // 1) Idle state: unified Sakuga engine, zero canvases, zero RAF loop, strict `style-src 'self'` (0 inline <style>).
      const idleState = await session.evalJs(`(() => {
        const slider = document.getElementById('player-volume-slider');
        const toast = document.getElementById('toast-banner');
        const phaseTabs = document.getElementById('phase-strip');
        const audio = document.getElementById('audio-player');
        const headStyles = Array.from(document.querySelectorAll('head style'));
        const sliderShadowStyles = slider.shadowRoot ? slider.shadowRoot.querySelectorAll('style').length : 0;
        const toastShadowStyles = toast?.shadowRoot ? toast.shadowRoot.querySelectorAll('style').length : -1;
        const tabsShadowStyles = phaseTabs?.shadowRoot ? phaseTabs.shadowRoot.querySelectorAll('style').length : -1;
        const toastBox = toast?.shadowRoot?.querySelector('.toast') || null;
        const toastClose = toast?.shadowRoot?.querySelector('.x') || null;
        const toastRect = toast ? toast.getBoundingClientRect() : null;
        const hitAtToastCenter = toastRect && toastRect.width > 0 && toastRect.height > 0
          ? document.elementFromPoint(toastRect.left + toastRect.width / 2, toastRect.top + toastRect.height / 2)
          : null;
        if (toastClose) toastClose.focus();
        const focusedInactiveToast = document.activeElement === toast || (toast?.shadowRoot?.activeElement === toastClose);
        return {
          unifiedEngine: window.SakugaFX === window.StoryAudiobookSakugaFX,
          hasBase: typeof window.SakugaFX.Base === 'function',
          calm: window.StoryAudiobookSakugaFX.calm,
          sliderCalm: window.SakugaFX.calm,
          running: window.StoryAudiobookSakugaFX.isRunning,
          activeFrames: window.SakugaFX.activeFrames,
          feedbackCanvases: document.querySelectorAll('canvas.story-audiobook-sakuga-fx').length,
          sliderCanvases: document.querySelectorAll('canvas.sakuga-fx').length,
          headStyleCount: headStyles.length,
          sliderShadowStyles,
          toastDefined: Boolean(customElements.get('sakuga-toast')),
          toastHiddenAttr: Boolean(toast?.hidden),
          toastOpen: Boolean(toast?.open),
          toastShadowStyles,
          toastAdoptedSheets: toast?.shadowRoot?.adoptedStyleSheets?.length ?? 0,
          tabsDefined: Boolean(customElements.get('sakuga-tabs') && customElements.get('sakuga-studio-tabs')),
          tabsTag: phaseTabs?.tagName || null,
          tabsShadowStyles,
          tabsAdoptedSheets: phaseTabs?.shadowRoot?.adoptedStyleSheets?.length ?? 0,
          tabsOptionValues: phaseTabs ? Array.from(phaseTabs.querySelectorAll('option')).map((o) => o.value) : [],
          tabsOptionLabels: phaseTabs ? Array.from(phaseTabs.querySelectorAll('option')).map((o) => o.textContent.trim()) : [],
          settingsTabsTag: document.getElementById('settings-tabs')?.tagName || null,
          toastVisibility: toastBox ? getComputedStyle(toastBox).visibility : null,
          toastRect: toastRect ? { width: toastRect.width, height: toastRect.height, right: toastRect.right, bottom: toastRect.bottom } : null,
          inactiveHitIsToast: hitAtToastCenter === toast,
          focusedInactiveToast,
          popoverHidden: document.getElementById('volume-popover').hidden,
          sliderValue: slider.value,
          audioVolume: audio.volume,
          ariaLabel: slider.shadowRoot?.querySelector('input')?.getAttribute('aria-label') || null,
          visibleLabel: document.getElementById('player-volume-label')?.textContent?.trim() || null,
        };
      })()`);
      assert.equal(idleState.unifiedEngine, true, "window.SakugaFX and window.StoryAudiobookSakugaFX must be the same unified engine");
      assert.equal(idleState.hasBase, true, "Unified SakugaFX must expose Base");
      assert.equal(idleState.calm, reducedMotion, `Expected feedback calm=${reducedMotion}`);
      assert.equal(idleState.sliderCalm, reducedMotion, `Expected slider calm=${reducedMotion}`);
      assert.equal(idleState.running, false, "Idle page must not run engine loop");
      assert.equal(idleState.activeFrames, 0, "Idle page must have 0 active frame listeners");
      assert.equal(idleState.feedbackCanvases, 0, "Idle page must not create overlay canvas");
      assert.equal(idleState.sliderCanvases, 0, "Idle page must not create overlay canvas");
      assert.equal(idleState.headStyleCount, 0, "Zero inline <style> tags allowed in <head> under style-src 'self'");
      assert.equal(idleState.sliderShadowStyles, 0, "Zero inline <style> tags allowed in slider shadowRoot under style-src 'self'");
      assert.equal(idleState.toastDefined, true, "Upstream sakuga-toast must be registered");
      assert.equal(idleState.toastHiddenAttr, false, "#toast-banner must reserve its anchor when hidden");
      assert.equal(idleState.toastOpen, false, "#toast-banner starts closed at rest");
      assert.equal(idleState.toastShadowStyles, 0, "Zero inline <style> tags allowed in toast shadowRoot under style-src 'self'");
      assert.equal(idleState.toastAdoptedSheets, 1, "Upstream sakuga-toast must use adoptedStyleSheets");
      assert.equal(idleState.tabsDefined, true, "Upstream sakuga-tabs and legacy sakuga-studio-tabs must both be registered");
      assert.equal(idleState.tabsTag, "SAKUGA-TABS", "#phase-strip must use upstream <sakuga-tabs>");
      assert.equal(idleState.tabsShadowStyles, 0, "Zero inline <style> tags allowed in sakuga-tabs shadowRoot under style-src 'self'");
      assert.equal(idleState.tabsAdoptedSheets, 1, "Upstream sakuga-tabs must use adoptedStyleSheets");
      assert.deepEqual(idleState.tabsOptionValues, ["analyze", "translate", "assign_voices", "synthesize_audio", "merge_export"]);
      assert.deepEqual(idleState.tabsOptionLabels, ["Phân tích", "Dịch", "Gán giọng", "Tạo audio", "Ghép"]);
      assert.equal(idleState.settingsTabsTag, "SAKUGA-STUDIO-TABS", "Settings page must preserve distinct legacy <sakuga-studio-tabs>");
      assert.equal(idleState.toastVisibility, "hidden", "Inactive toast panel must stay visibility:hidden");
      assert.ok(idleState.toastRect && idleState.toastRect.width > 0 && idleState.toastRect.height >= 40, `Inactive toast host must reserve anchor rect: ${JSON.stringify(idleState.toastRect)}`);
      assert.equal(idleState.inactiveHitIsToast, false, "Inactive #toast-banner must pass through pointer hits");
      assert.equal(idleState.focusedInactiveToast, false, "Inactive #toast-banner close button must not accept focus");
      assert.equal(idleState.popoverHidden, true, "Volume popover starts collapsed at rest");
      assert.equal(idleState.sliderValue, "30", "Initial volume slider value must be 30");
      assert.ok(Math.abs(idleState.audioVolume - 0.3) < 0.001, `Initial audio.volume must be 0.3, got ${idleState.audioVolume}`);
      assert.equal(idleState.ariaLabel, "Âm lượng", "Slider aria-label must use proper Vietnamese spelling 'Âm lượng'");
      assert.equal(idleState.visibleLabel, "Âm lượng", "Popover volume label must be 'Âm lượng'");

      // 2) Instrument unified SakugaFX effect calls + FIFO requestAnimationFrame pixel sampler on import success.
      await session.evalJs(`(() => {
        window.__fxLog = [];
        window.__importProbeArmed = true;
        window.__vfxPixelProbe = {
          triggered: false,
          done: false,
          framesSampled: 0,
          maxNonTransparentPixels: 0,
          maxAlpha: 0,
          anchorInViewport: false,
          canvasInterceptsPointer: false,
          sampleBox: null,
          toastRect: null,
        };

        const sampleCanvasNearToast = () => {
          const canvas = document.querySelector('canvas.story-audiobook-sakuga-fx');
          const toast = document.getElementById('toast-banner');
          if (!canvas || !toast || toast.hidden) {
            return { nonTransparent: 0, maxAlpha: 0 };
          }
          const rect = toast.getBoundingClientRect();
          const vw = window.innerWidth || 1280;
          const vh = window.innerHeight || 800;
          const anchorX = Math.min(vw - 28, Math.max(28, rect.left + rect.width * 0.92));
          const anchorY = Math.min(vh - 28, Math.max(28, rect.top + rect.height * 0.5));
          const inVp = anchorX >= 0 && anchorX <= vw && anchorY >= 0 && anchorY <= vh;
          const hitEl = document.elementFromPoint(anchorX, anchorY);
          const scaleX = canvas.width / Math.max(1, vw);
          const scaleY = canvas.height / Math.max(1, vh);
          const radius = 90;
          const bx = Math.max(0, Math.floor((anchorX - radius) * scaleX));
          const by = Math.max(0, Math.floor((anchorY - radius) * scaleY));
          const bw = Math.max(1, Math.min(canvas.width - bx, Math.ceil(radius * 2 * scaleX)));
          const bh = Math.max(1, Math.min(canvas.height - by, Math.ceil(radius * 2 * scaleY)));
          const ctx = canvas.getContext('2d');
          const img = ctx.getImageData(bx, by, bw, bh).data;
          let nonTransparent = 0;
          let maxAlpha = 0;
          for (let i = 3; i < img.length; i += 4) {
            const a = img[i];
            if (a > 0) {
              nonTransparent += 1;
              if (a > maxAlpha) maxAlpha = a;
            }
          }
          return {
            nonTransparent,
            maxAlpha,
            inVp,
            canvasInterceptsPointer: hitEl === canvas,
            sampleBox: { bx, by, bw, bh, canvasW: canvas.width, canvasH: canvas.height },
            toastRect: { left: rect.left, top: rect.top, width: rect.width, height: rect.height },
          };
        };

        window.__sampleCanvasNearToast = sampleCanvasNearToast;

        const startPixelSampler = () => {
          if (window.__vfxPixelProbe.triggered) return;
          window.__vfxPixelProbe.triggered = true;
          const deadline = performance.now() + 2000;
          const step = () => {
            window.__vfxPixelProbe.framesSampled += 1;
            const s = sampleCanvasNearToast();
            if (s.inVp) window.__vfxPixelProbe.anchorInViewport = true;
            if (s.canvasInterceptsPointer) window.__vfxPixelProbe.canvasInterceptsPointer = true;
            if (s.sampleBox) window.__vfxPixelProbe.sampleBox = s.sampleBox;
            if (s.toastRect) window.__vfxPixelProbe.toastRect = s.toastRect;
            if (s.nonTransparent > window.__vfxPixelProbe.maxNonTransparentPixels) {
              window.__vfxPixelProbe.maxNonTransparentPixels = s.nonTransparent;
            }
            if (s.maxAlpha > window.__vfxPixelProbe.maxAlpha) {
              window.__vfxPixelProbe.maxAlpha = s.maxAlpha;
            }
            if (
              window.__vfxPixelProbe.maxNonTransparentPixels > 0 ||
              !window.StoryAudiobookSakugaFX.isRunning ||
              performance.now() >= deadline ||
              window.__vfxPixelProbe.framesSampled >= 40
            ) {
              window.__vfxPixelProbe.done = true;
              return;
            }
            window.requestAnimationFrame(step);
          };
          window.requestAnimationFrame(step);
        };

        for (const name of ['burst', 'shards', 'ring', 'kira']) {
          const orig = window.StoryAudiobookSakugaFX[name];
          window.StoryAudiobookSakugaFX[name] = function(...args) {
            window.__fxLog.push({ name, t: performance.now() });
            const res = orig.apply(this, args);
            if (window.__importProbeArmed && (name === 'burst' || name === 'shards')) {
              startPixelSampler();
            }
            return res;
          };
        }
      })()`);

      // 3) Upload real EPUB via #import-file-input and confirm import dialog.
      await session.setFileInput("#import-file-input", [epubPath]);
      await session.waitFor(
        `Boolean(document.getElementById('project-import-dialog')?.open) && !document.getElementById('project-import-submit-btn')?.disabled`,
        { timeoutMs: 10000, label: "import preview dialog opens and readies submit" },
      );
      await session.evalJs(`document.getElementById('project-import-submit-btn').click()`);
      const importWaitExpr = reducedMotion
        ? `!document.getElementById('project-import-dialog').open && document.querySelectorAll('#project-list button').length >= 2 && document.getElementById('toast-banner').open && document.getElementById('toast-banner').getAttribute('tone') === 'success'`
        : `!document.getElementById('project-import-dialog').open && document.querySelectorAll('#project-list button').length >= 2 && document.getElementById('toast-banner').open && document.getElementById('toast-banner').getAttribute('tone') === 'success' && window.__vfxPixelProbe.done`;
      await session.waitFor(importWaitExpr, { timeoutMs: 10000, label: "EPUB import toast and rAF pixel probe" });
      await session.evalJs(`window.__importProbeArmed = false`);
      if (reducedMotion) await sleep(80);

      const afterImport = await session.evalJs(`({
        title: document.getElementById('project-title').textContent,
        toastTone: document.getElementById('toast-banner').getAttribute('tone'),
        toastOpen: Boolean(document.getElementById('toast-banner').open),
        toastMsg: document.getElementById('toast-banner').shadowRoot?.querySelector('.msg')?.textContent || '',
        toastRole: document.getElementById('toast-banner').shadowRoot?.querySelector('.msg')?.getAttribute('role') || null,
        canvases: document.querySelectorAll('canvas.story-audiobook-sakuga-fx').length,
        ariaHidden: document.querySelector('canvas.story-audiobook-sakuga-fx')?.getAttribute('aria-hidden') || null,
        pointerEvents: document.querySelector('canvas.story-audiobook-sakuga-fx')
          ? getComputedStyle(document.querySelector('canvas.story-audiobook-sakuga-fx')).pointerEvents
          : null,
        position: document.querySelector('canvas.story-audiobook-sakuga-fx')
          ? getComputedStyle(document.querySelector('canvas.story-audiobook-sakuga-fx')).position
          : null,
        fxLog: window.__fxLog.map((e) => e.name),
        pixelProbe: window.__vfxPixelProbe,
      })`);

      assert.equal(afterImport.toastTone, "success", "Import success toast must have tone='success'");
      assert.equal(afterImport.toastOpen, true, "Import success toast must be open");
      assert.equal(afterImport.toastRole, "status", "Upstream toast message must expose role='status'");
      assert.ok(afterImport.toastMsg.includes("Đã tạo dự án"), `Expected localized import toast message, got: ${afterImport.toastMsg}`);

      if (reducedMotion) {
        assert.equal(afterImport.canvases, 0, "Reduced motion must create zero feedback canvas");
        assert.equal(afterImport.fxLog.length, 0, "Reduced motion must emit zero feedback effects");
        assert.equal(afterImport.pixelProbe.maxNonTransparentPixels, 0, "Reduced motion must paint zero pixels");
        assert.equal(await session.evalJs(`window.SakugaFX.isRunning`), false, "Reduced motion toast must not start RAF");
      } else {
        assert.equal(afterImport.canvases, 1, "Normal motion must create exactly one feedback canvas");
        assert.equal(afterImport.ariaHidden, "true");
        assert.equal(afterImport.pointerEvents, "none");
        assert.equal(afterImport.position, "fixed");
        assert.ok(
          afterImport.fxLog.includes("burst") && afterImport.fxLog.includes("shards"),
          `Expected burst + shards on import, got: ${JSON.stringify(afterImport.fxLog)}`,
        );
        assert.equal(
          afterImport.pixelProbe.anchorInViewport,
          true,
          `Import VFX anchor must be inside viewport: ${JSON.stringify(afterImport.pixelProbe)}`,
        );
        assert.equal(
          afterImport.pixelProbe.canvasInterceptsPointer,
          false,
          "Overlay canvas must not intercept pointer hits",
        );
        assert.ok(
          afterImport.pixelProbe.maxNonTransparentPixels > 0 && afterImport.pixelProbe.maxAlpha > 0,
          `Expected actually painted non-transparent pixels near toast during active animation frame: ${JSON.stringify(afterImport.pixelProbe)}`,
        );

        await session.waitFor(`!document.getElementById('toast-banner').open && !window.StoryAudiobookSakugaFX.isRunning && window.StoryAudiobookSakugaFX.activeCount === 0 && window.StoryAudiobookSakugaFX.activeFrames === 0`, {
          timeoutMs: 7000,
          label: "import toast default 2.6s hold and VFX settle",
        });
        const afterSettle = await session.evalJs(`window.__sampleCanvasNearToast()`);
        assert.equal(
          afterSettle.nonTransparent,
          0,
          `Canvas must clear cleanly after animation completes, got ${afterSettle.nonTransparent} leftover pixels`,
        );
      }

      const dockHiddenOnSilent = await session.evalJs(`(() => {
        const dock = document.getElementById('listening-dock');
        return {
          hidden: Boolean(dock?.hidden),
          height: dock ? dock.getBoundingClientRect().height : -1,
          hasBodyClass: document.body.classList.contains('has-listening-dock'),
        };
      })()`);
      assert.equal(dockHiddenOnSilent.hidden, true, "Listening dock must be hidden on newly imported silent EPUB");
      assert.equal(dockHiddenOnSilent.height, 0, "Hidden listening dock must have 0px height");
      assert.equal(dockHiddenOnSilent.hasBodyClass, false, "Body must omit has-listening-dock when dock is hidden");

      // 4) Select seeded project with real playable MP3 and click #play-pause-btn.
      await session.evalJs(`(() => {
        window.__fxLog = [];
        const btns = Array.from(document.querySelectorAll('#project-list button'));
        const target = btns.find((b) => (b.dataset.projectTitle || b.title || '').includes('Truyện Nghe Thử'));
        if (!target) throw new Error('Seeded project tile missing');
        target.click();
      })()`);
      await session.waitFor(`!document.getElementById('play-pause-btn').disabled`, {
        timeoutMs: 8000,
        label: "seeded chapter play button enabled",
      });

      await session.evalJs(`(() => {
        const audio = document.getElementById('audio-player');
        window.__playedCount = 0;
        audio.addEventListener('playing', () => { window.__playedCount += 1; });
        document.getElementById('play-pause-btn').click();
      })()`);

      await session.waitFor(`window.__playedCount >= 1 && !document.getElementById('listening-dock').hidden && !document.getElementById('listening-dock').classList.contains('is-idle')`, {
        timeoutMs: 8000,
        label: "real MP3 playing event and active listening dock",
      });

      if (!reducedMotion) {
        await session.waitFor(`window.__fxLog.length >= 2`, {
          timeoutMs: 5000,
          label: "playback VFX fires",
        });
        const afterPlay = await session.evalJs(`({
          playedCount: window.__playedCount,
          fxLog: window.__fxLog.map((e) => e.name),
          canvases: document.querySelectorAll('canvas.story-audiobook-sakuga-fx').length,
        })`);
        assert.ok(afterPlay.playedCount >= 1, "Real MP3 playback must emit playing event");
        assert.ok(
          afterPlay.fxLog.includes("ring") && afterPlay.fxLog.includes("kira"),
          `Playback must fire ring + kira, got: ${JSON.stringify(afterPlay.fxLog)}`,
        );
        assert.equal(afterPlay.canvases, 1, "Must reuse single shared feedback canvas");

        await session.waitFor(`!window.StoryAudiobookSakugaFX.isRunning && window.StoryAudiobookSakugaFX.activeCount === 0`, {
          timeoutMs: 5000,
          label: "playback VFX settle",
        });

        // 5) Pause and resume -> real `playing` event fires again, MUST NOT repeat effect.
        const prevPlayed = afterPlay.playedCount;
        await session.evalJs(`(async () => {
          window.__fxLog = [];
          const audio = document.getElementById('audio-player');
          audio.pause();
          await audio.play();
        })()`);
        await session.waitFor(`window.__playedCount > ${prevPlayed}`, {
          timeoutMs: 5000,
          label: "pause/resume second playing event",
        });
        const afterResume = await session.evalJs(`window.__fxLog.map((e) => e.name)`);
        assert.equal(afterResume.length, 0, `Pause/resume must not repeat playback VFX, got: ${JSON.stringify(afterResume)}`);
      }

      // 6) Open Volume Popover & verify <sakuga-slider> (real pointer, keyboard, native sync, FormData, mobile touch).
      await session.evalJs(`document.getElementById('volume-toggle-btn').click()`);
      await session.waitFor(`!document.getElementById('volume-popover').hidden`, {
        timeoutMs: 4000,
        label: "volume popover opens",
      });

      const desktopDock = await session.evalJs(`(() => {
        const slider = document.getElementById('player-volume-slider');
        const box = slider.shadowRoot.querySelector('.sld');
        const rect = box.getBoundingClientRect();
        const audio = document.getElementById('audio-player');
        return {
          overflow: document.documentElement.scrollWidth - window.innerWidth,
          rect: { left: rect.left, top: rect.top, width: rect.width, height: rect.height, right: rect.right, bottom: rect.bottom },
          vw: window.innerWidth,
          vh: window.innerHeight,
          value: slider.value,
          volume: audio.volume,
        };
      })()`);
      assert.ok(desktopDock.overflow <= 2, `Desktop active dock horizontal overflow: ${desktopDock.overflow}px`);
      assert.ok(desktopDock.rect.width >= 100 && desktopDock.rect.height >= 40, `Slider must be visible in popover: ${JSON.stringify(desktopDock.rect)}`);
      assert.ok(desktopDock.rect.right <= desktopDock.vw && desktopDock.rect.bottom <= desktopDock.vh, "Slider must stay inside desktop viewport");
      assert.equal(desktopDock.value, "30");
      assert.ok(Math.abs(desktopDock.volume - 0.3) < 0.001);

      // 6a) Real CDP pointer drag right
      await session.evalJs(`(() => {
        window.__sliderEvents = { input: 0, change: 0 };
        const slider = document.getElementById('player-volume-slider');
        slider.addEventListener('input', () => { window.__sliderEvents.input += 1; });
        slider.addEventListener('change', () => { window.__sliderEvents.change += 1; });
        window.__sliderPixelMax = 0;
        if (!window.SakugaFX.calm) {
          const sample = () => {
            const c = document.querySelector('canvas.sakuga-fx');
            if (c) {
              const ctx = c.getContext('2d');
              const r = slider.shadowRoot.querySelector('.sld').getBoundingClientRect();
              const sx = c.width / Math.max(1, window.innerWidth);
              const sy = c.height / Math.max(1, window.innerHeight);
              const bx = Math.max(0, Math.floor((r.left - 80) * sx));
              const by = Math.max(0, Math.floor((r.top - 120) * sy));
              const bw = Math.max(1, Math.min(c.width - bx, Math.ceil((r.width + 180) * sx)));
              const bh = Math.max(1, Math.min(c.height - by, Math.ceil((r.height + 160) * sy)));
              const data = ctx.getImageData(bx, by, bw, bh).data;
              let count = 0;
              for (let i = 3; i < data.length; i += 4) if (data[i] > 0) count += 1;
              if (count > window.__sliderPixelMax) window.__sliderPixelMax = count;
            }
            if (window.__samplingSliderFx) requestAnimationFrame(sample);
          };
          window.__samplingSliderFx = true;
          requestAnimationFrame(sample);
        }
      })()`);

      const dragY = desktopDock.rect.top + desktopDock.rect.height / 2;
      const startX = desktopDock.rect.left + desktopDock.rect.width * 0.3;
      const endX = desktopDock.rect.left + desktopDock.rect.width * 0.92;
      await dispatchMouseDrag(session, startX, dragY, endX, dragY, async () => {
        const held = await session.evalJs(`({
          value: Number(document.getElementById('player-volume-slider').value),
          volume: document.getElementById('audio-player').volume,
          events: window.__sliderEvents,
        })`);
        assert.ok(held.value >= 70 && held.events.input > 0, "Dragging must update the slider before release");
        assert.equal(held.events.change, 0, "The commit event must wait until release");
        assert.ok(Math.abs(held.volume - held.value / 100) < 0.011, "Dragging must adjust audio before release");
      });
      await sleep(160);

      const afterMouseDrag = await session.evalJs(`(() => {
        window.__samplingSliderFx = false;
        const slider = document.getElementById('player-volume-slider');
        const audio = document.getElementById('audio-player');
        return {
          value: Number(slider.value),
          volume: audio.volume,
          events: window.__sliderEvents,
          sliderCanvases: document.querySelectorAll('canvas.sakuga-fx').length,
          feedbackCanvases: document.querySelectorAll('canvas.story-audiobook-sakuga-fx').length,
          sliderPixelMax: window.__sliderPixelMax,
        };
      })()`);
      assert.ok(afterMouseDrag.value >= 70, `Expected mouse drag to raise slider >= 70, got ${afterMouseDrag.value}`);
      assert.ok(Math.abs(afterMouseDrag.volume - afterMouseDrag.value / 100) < 0.011, "Mouse drag must sync audio.volume");
      assert.ok(afterMouseDrag.events.input >= 1 && afterMouseDrag.events.change >= 1);
      if (reducedMotion) {
        assert.equal(afterMouseDrag.sliderCanvases, 0);
        assert.equal(afterMouseDrag.feedbackCanvases, 0);
      } else {
        assert.equal(afterMouseDrag.sliderCanvases, 1);
        assert.equal(afterMouseDrag.feedbackCanvases, 1);
        assert.ok(afterMouseDrag.sliderPixelMax > 0, "Fast slider drag should paint non-transparent pixels on canvas.sakuga-fx");
      }

      // 6b) Keyboard ArrowLeft / ArrowRight on focused slider
      await session.evalJs(`document.getElementById('player-volume-slider').focus()`);
      const beforeKey = await session.evalJs(`Number(document.getElementById('player-volume-slider').value)`);
      await dispatchKey(session, "ArrowLeft", "ArrowLeft", 37);
      await dispatchKey(session, "ArrowLeft", "ArrowLeft", 37);
      await sleep(40);
      const afterArrowLeft = await session.evalJs(`({
        value: Number(document.getElementById('player-volume-slider').value),
        volume: document.getElementById('audio-player').volume,
      })`);
      assert.equal(afterArrowLeft.value, beforeKey - 2);
      assert.ok(Math.abs(afterArrowLeft.volume - afterArrowLeft.value / 100) < 0.011);

      await dispatchKey(session, "ArrowRight", "ArrowRight", 39);
      await sleep(40);
      const afterArrowRight = await session.evalJs(`({
        value: Number(document.getElementById('player-volume-slider').value),
        volume: document.getElementById('audio-player').volume,
      })`);
      assert.equal(afterArrowRight.value, beforeKey - 1);

      // 6c) Native audio volumechange & mute/unmute sync
      await session.evalJs(`document.getElementById('audio-player').volume = 0.64`);
      await session.waitFor(`document.getElementById('player-volume-slider').value === '64'`, { label: "native volumechange sync" });
      await session.evalJs(`document.getElementById('audio-player').muted = true`);
      await session.waitFor(`document.getElementById('player-volume-slider').value === '0'`, { label: "native mute sync" });
      assert.equal(await session.evalJs(`document.getElementById('audio-player').volume`), 0.64);
      await session.evalJs(`document.getElementById('audio-player').muted = false`);
      await session.waitFor(`document.getElementById('player-volume-slider').value === '64'`, { label: "native unmute sync" });

      // 6d) FormData association check
      const formVal = await session.evalJs(`(() => {
        const form = document.createElement('form');
        const slider = document.getElementById('player-volume-slider');
        form.id = 'test-volume-form';
        document.body.appendChild(form);
        slider.setAttribute('form', form.id);
        const submitted = new FormData(form).get('volume');
        slider.removeAttribute('form');
        form.remove();
        return { submitted, value: slider.value };
      })()`);
      assert.equal(formVal.submitted, formVal.value, "sakuga-slider must expose its value in FormData");

      // 6e) Mobile 390x844 responsive width check + real CDP touch drag
      await session.setViewport({ width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
      await session.send("Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: 1 });
      await session.waitFor(`window.matchMedia('(max-width: 767px)').matches`, {
        timeoutMs: 5000,
        label: "mobile 390px layout active",
      });
      await sleep(60);

      const mobileDock = await session.evalJs(`(() => {
        if (document.getElementById('volume-popover').hidden) {
          document.getElementById('volume-toggle-btn').click();
        }
        const slider = document.getElementById('player-volume-slider');
        const box = slider.shadowRoot.querySelector('.sld');
        const rect = box.getBoundingClientRect();
        return {
          overflow: document.documentElement.scrollWidth - window.innerWidth,
          rect: { left: rect.left, top: rect.top, width: rect.width, height: rect.height, right: rect.right, bottom: rect.bottom },
          vw: window.innerWidth,
          vh: window.innerHeight,
        };
      })()`);
      assert.ok(mobileDock.overflow <= 2, `Mobile 390px horizontal overflow: ${mobileDock.overflow}px`);
      assert.ok(mobileDock.rect.width >= 100, `Mobile slider width too small: ${mobileDock.rect.width}`);
      assert.ok(mobileDock.rect.right <= mobileDock.vw, `Mobile slider overflows right edge: ${JSON.stringify(mobileDock)}`);

      const touchY = mobileDock.rect.top + mobileDock.rect.height / 2;
      const touchStartX = mobileDock.rect.left + mobileDock.rect.width * 0.15;
      const touchEndX = mobileDock.rect.left + mobileDock.rect.width * 0.78;
      await dispatchTouchDrag(session, touchStartX, touchY, touchEndX, touchY, 5, 14);
      await sleep(100);

      const afterTouchDrag = await session.evalJs(`({
        value: Number(document.getElementById('player-volume-slider').value),
        volume: document.getElementById('audio-player').volume,
        overflow: document.documentElement.scrollWidth - window.innerWidth,
      })`);
      assert.ok(afterTouchDrag.value >= 55, `Expected mobile touch drag to update slider >= 55, got ${afterTouchDrag.value}`);
      assert.ok(Math.abs(afterTouchDrag.volume - afterTouchDrag.value / 100) < 0.011);
      assert.ok(afterTouchDrag.overflow <= 2);

      // 6f) Upstream <sakuga-button> integration check (real shadow button, Bắt đầu/Confirm/Cancel, Auto toggle, folder icon, impact & done() check)
      const btnCheck = await session.evalJs(`(() => {
        const primaryBtn = document.getElementById('primary-action-btn');
        const primaryLabel = document.getElementById('primary-action-label')?.textContent?.trim() || '';
        const autoToggle = document.getElementById('phase-auto-toggle');
        const folderBtn = document.getElementById('open-audio-folder-btn');
        const voiceSaveBtn = document.getElementById('voice-dialog-save-btn');
        const voiceCancelBtn = document.getElementById('voice-dialog-cancel-btn');
        const exportSk = document.getElementById('export-output-sk');
        const exportBtn = document.getElementById('export-output-btn');
        const innerBtn = primaryBtn?.shadowRoot?.querySelector('button.btn');
        const okSvg = primaryBtn?.shadowRoot?.querySelector('svg.ok');
        const btnShadowStyles = primaryBtn?.shadowRoot?.querySelectorAll('style').length ?? -1;

        // Verify disabled semantics on a temporary upstream <sakuga-button disabled>
        const disBtn = document.createElement('sakuga-button');
        disBtn.setAttribute('disabled', '');
        let disClicks = 0;
        disBtn.addEventListener('click', () => { disClicks += 1; });
        document.body.appendChild(disBtn);
        disBtn.click();
        const disInnerDisabled = Boolean(disBtn.shadowRoot?.querySelector('button.btn')?.disabled);
        disBtn.remove();

        // Verify real upstream impact() + done() animation & settle on primary button via paused + advance(dt)
        const wasDisabled = primaryBtn.disabled;
        primaryBtn.disabled = false;
        window.SakugaFX.paused = true;
        primaryBtn.impact();
        const invDuringImpact = Boolean(innerBtn.classList.contains('inv'));
        let peakCanvasPixels = 0;
        let peakBackCanvases = 0;
        for (let i = 0; i < 8; i++) {
          window.SakugaFX.advance(1 / 60);
          peakBackCanvases = Math.max(peakBackCanvases, primaryBtn.shadowRoot.querySelectorAll('canvas.back').length);
          const c = window.SakugaFX.canvas;
          if (c && c.width > 0 && c.height > 0) {
            const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
            let nz = 0;
            for (let k = 3; k < d.length; k += 4) if (d[k] > 0) nz += 1;
            if (nz > peakCanvasPixels) peakCanvasPixels = nz;
          }
        }
        primaryBtn.done(1.0);
        let peakOkVal = 0;
        for (let i = 0; i < 20; i++) {
          window.SakugaFX.advance(1 / 60);
          const okVal = parseFloat(innerBtn.style.getPropertyValue('--ok') || '0');
          if (okVal > peakOkVal) peakOkVal = okVal;
        }
        for (let i = 0; i < 120; i++) window.SakugaFX.advance(1 / 60);
        const settledOkVal = parseFloat(innerBtn.style.getPropertyValue('--ok') || '0');
        const settledBackCanvases = primaryBtn.shadowRoot.querySelectorAll('canvas.back').length;
        const settledInv = Boolean(innerBtn.classList.contains('inv'));
        const overlayCount = document.querySelectorAll('canvas.sakuga-fx').length;
        window.SakugaFX.paused = false;
        primaryBtn.disabled = wasDisabled;

        return {
          primaryTag: primaryBtn?.tagName || null,
          primaryLabel,
          autoToggleTag: autoToggle?.tagName || null,
          autoToggleChecked: Boolean(autoToggle?.checked),
          folderBtnTag: folderBtn?.tagName || null,
          voiceSaveTag: voiceSaveBtn?.tagName || null,
          voiceCancelTag: voiceCancelBtn?.tagName || null,
          exportRemoved: !exportSk && !exportBtn,
          hasInnerBtn: Boolean(innerBtn),
          hasOkSvg: Boolean(okSvg),
          hasDoneMethod: typeof primaryBtn?.done === 'function',
          btnShadowStyles,
          disClicks,
          disInnerDisabled,
          invDuringImpact,
          peakCanvasPixels,
          peakBackCanvases,
          peakOkVal,
          settledOkVal,
          settledBackCanvases,
          settledInv,
          overlayCount,
          isRunningAfterSettle: window.SakugaFX.isRunning,
        };
      })()`);
      assert.equal(btnCheck.primaryTag, "SAKUGA-BUTTON");
      assert.notEqual(btnCheck.primaryLabel, "Confirm", "Studio primary button must not use old English 'Confirm' label");
      assert.ok(
        btnCheck.primaryLabel === "Bắt đầu" || btnCheck.primaryLabel.includes("Cài đặt"),
        `Expected Studio primary label to be 'Bắt đầu' or settings blocker label, got: ${btnCheck.primaryLabel}`,
      );
      assert.equal(btnCheck.autoToggleTag, "SAKUGA-TOGGLE");
      assert.equal(btnCheck.autoToggleChecked, true);
      assert.equal(btnCheck.folderBtnTag, "BUTTON");
      assert.equal(btnCheck.voiceSaveTag, "SAKUGA-BUTTON");
      assert.equal(btnCheck.voiceCancelTag, "SAKUGA-BUTTON");
      assert.equal(btnCheck.exportRemoved, true, "Export Final Output controls must be removed from Studio");
      assert.equal(btnCheck.hasInnerBtn, true);
      assert.equal(btnCheck.hasOkSvg, true);
      assert.equal(btnCheck.hasDoneMethod, true);
      assert.equal(btnCheck.btnShadowStyles, 0, "Upstream sakuga-button must use adoptedStyleSheets with 0 inline <style> tags");
      assert.equal(btnCheck.disClicks, 0, "Disabled sakuga-button must not fire click");
      assert.equal(btnCheck.disInnerDisabled, true);
      assert.equal(btnCheck.settledBackCanvases, 0, "Back-layer canvas must clean up after settle");
      assert.equal(btnCheck.isRunningAfterSettle, false, "Engine must sleep after upstream button settles");
      if (reducedMotion) {
        assert.equal(btnCheck.peakCanvasPixels, 0, "Reduced motion must draw 0 canvas pixels");
        assert.equal(btnCheck.peakBackCanvases, 0, "Reduced motion must create 0 back canvases");
        assert.equal(btnCheck.overlayCount, 0, "Reduced motion must create 0 overlay canvases");
        assert.ok(btnCheck.peakOkVal >= 0.99, `Reduced motion done() must snap static check --ok=1, got ${btnCheck.peakOkVal}`);
      } else {
        assert.equal(btnCheck.invDuringImpact, true, "Primary impact() must apply .inv frame");
        assert.equal(btnCheck.settledInv, false, ".inv frame must clear after impact");
        assert.ok(btnCheck.peakCanvasPixels > 0, "Primary impact() must paint real non-transparent pixels on overlay");
        assert.equal(btnCheck.peakBackCanvases, 1, "Primary impact() must lazily mount back-layer canvas");
        assert.ok(btnCheck.peakOkVal >= 0.95, `Primary done() must animate check --ok >= 0.95, got ${btnCheck.peakOkVal}`);
        assert.ok(btnCheck.settledOkVal <= 0.01, `Primary done() check must settle back to 0, got ${btnCheck.settledOkVal}`);
        assert.equal(btnCheck.overlayCount, 1, "Must keep exactly 1 shared page overlay canvas");
      }

      // 6g) Upstream <sakuga-toast> product regression: mobile 390px readability & dock clearance,
      //     tone distinction, modal <dialog> top-layer access + dismiss + no duplicate status,
      //     default 2.6s & explicit duration, reentrant show restart, and live reduced-motion toggle.
      const mobileToastLayout = await session.evalJs(`(() => {
        const toast = document.getElementById('toast-banner');
        const box = toast.shadowRoot.querySelector('.toast');
        const msg = toast.shadowRoot.querySelector('.msg');
        const dock = document.getElementById('listening-dock');
        const longMsg = 'Đã lưu cài đặt. Địa chỉ AI mới sẽ yêu cầu xác nhận gửi dữ liệu trước khi chạy.';
        const toneBg = {};
        const tonePri = {};
        for (const tone of ['info', 'success', 'error']) {
          toast.setAttribute('tone', tone);
          const cs = getComputedStyle(box);
          toneBg[tone] = cs.backgroundColor;
          tonePri[tone] = getComputedStyle(toast.shadowRoot.querySelector('.ic')).backgroundColor;
        }
        toast.setAttribute('tone', 'error');
        toast.setAttribute('duration', '3');
        window.SakugaFX.paused = true;
        toast.show(longMsg);
        for (let i = 0; i < 45; i++) window.SakugaFX.advance(1 / 60);
        const boxRect = box.getBoundingClientRect();
        const dockRect = dock.getBoundingClientRect();
        const closeBtn = toast.shadowRoot.querySelector('.x');
        const closeRect = closeBtn.getBoundingClientRect();
        const hitClose = document.elementFromPoint(closeRect.left + closeRect.width / 2, closeRect.top + closeRect.height / 2);
        const res = {
          toneBg,
          tonePri,
          msgText: msg.textContent,
          msgScrollW: msg.scrollWidth,
          msgClientW: msg.clientWidth,
          boxRect: { left: boxRect.left, right: boxRect.right, top: boxRect.top, bottom: boxRect.bottom, height: boxRect.height },
          dockHidden: Boolean(dock.hidden),
          dockHeight: dockRect.height,
          dockTop: dockRect.top,
          vw: window.innerWidth,
          vh: window.innerHeight,
          overflow: document.documentElement.scrollWidth - window.innerWidth,
          hitCloseIsToast: hitClose === toast,
        };
        toast.hide();
        for (let i = 0; i < 60; i++) window.SakugaFX.advance(1 / 60);
        toast.removeAttribute('duration');
        window.SakugaFX.paused = false;
        return res;
      })()`);
      assert.equal(mobileToastLayout.msgText, "Đã lưu cài đặt. Địa chỉ AI mới sẽ yêu cầu xác nhận gửi dữ liệu trước khi chạy.");
      assert.ok(mobileToastLayout.msgScrollW <= mobileToastLayout.msgClientW + 2, `Long mobile toast message must wrap without truncation: scrollW=${mobileToastLayout.msgScrollW} clientW=${mobileToastLayout.msgClientW}`);
      assert.ok(mobileToastLayout.boxRect.left >= 0 && mobileToastLayout.boxRect.right <= mobileToastLayout.vw + 1, `Mobile toast must fit viewport: ${JSON.stringify(mobileToastLayout.boxRect)}`);
      assert.equal(mobileToastLayout.dockHidden, false, "Listening dock must be visible on seeded audio project");
      assert.ok(mobileToastLayout.dockHeight > 40, `Expected visible listening dock height > 40px, got ${mobileToastLayout.dockHeight}`);
      assert.ok(mobileToastLayout.boxRect.bottom <= mobileToastLayout.dockTop + 1, `Mobile toast must stay above #listening-dock: toast.bottom=${mobileToastLayout.boxRect.bottom} dock.top=${mobileToastLayout.dockTop}`);
      assert.ok(mobileToastLayout.overflow <= 2, `Mobile toast must not cause horizontal overflow: ${mobileToastLayout.overflow}`);
      assert.equal(mobileToastLayout.hitCloseIsToast, true, "Active toast close button must be hit-testable");
      assert.notEqual(mobileToastLayout.toneBg.info, mobileToastLayout.toneBg.success, "info and success tones must have distinct backgrounds");
      assert.notEqual(mobileToastLayout.toneBg.success, mobileToastLayout.toneBg.error, "success and error tones must have distinct backgrounds");
      assert.notEqual(mobileToastLayout.tonePri.info, mobileToastLayout.tonePri.error, "info and error icon badges must have distinct fills");

      // Also verify mobile 390px toast positioning WITHOUT #listening-dock (no awkward dock gap when dock hidden)
      const mobileToastNoDock = await session.evalJs(`(() => {
        const dock = document.getElementById('listening-dock');
        const wasHidden = dock.hidden;
        const hadClass = document.body.classList.contains('has-listening-dock');
        dock.hidden = true;
        document.body.classList.remove('has-listening-dock');
        const toast = document.getElementById('toast-banner');
        const box = toast.shadowRoot.querySelector('.toast');
        toast.setAttribute('tone', 'info');
        toast.setAttribute('duration', '3');
        window.SakugaFX.paused = true;
        toast.show('Thông báo không có thanh phát');
        for (let i = 0; i < 45; i++) window.SakugaFX.advance(1 / 60);
        const boxRect = box.getBoundingClientRect();
        const res = {
          bottom: boxRect.bottom,
          top: boxRect.top,
          left: boxRect.left,
          right: boxRect.right,
          vw: window.innerWidth,
          vh: window.innerHeight,
          dockHeight: dock.getBoundingClientRect().height,
        };
        toast.hide();
        for (let i = 0; i < 60; i++) window.SakugaFX.advance(1 / 60);
        toast.removeAttribute('duration');
        window.SakugaFX.paused = false;
        dock.hidden = wasHidden;
        document.body.classList.toggle('has-listening-dock', hadClass);
        return res;
      })()`);
      assert.equal(mobileToastNoDock.dockHeight, 0, "Hidden mobile dock must take 0px height");
      assert.ok(mobileToastNoDock.bottom <= mobileToastNoDock.vh + 1 && mobileToastNoDock.vh - mobileToastNoDock.bottom <= 48, `Mobile toast without dock must sit cleanly near viewport bottom: bottom=${mobileToastNoDock.bottom} vh=${mobileToastNoDock.vh}`);
      assert.ok(mobileToastNoDock.bottom > mobileToastLayout.boxRect.bottom + 80, `Mobile toast without dock (${mobileToastNoDock.bottom}) should sit lower than with dock (${mobileToastLayout.boxRect.bottom})`);

      // Dedicated Settings page real settings save on mobile 390px: toast stays hosted on document.body,
      // exposes accessible status without duplicate polite announcement on #settings-save-status,
      // and supports usable dismiss before returning cleanly to Studio.
      await session.evalJs(`document.getElementById('mobile-setup-btn').click()`);
      await session.waitFor(
        `(() => {
          const page = document.getElementById('settings-page');
          const studio = document.getElementById('studio');
          return Boolean(page && !page.hidden && getComputedStyle(page).display !== 'none' && page.getBoundingClientRect().width > 0)
            && Boolean(!studio || studio.hidden)
            && /^#settings(?:\\/(ai|tts|overview))?$/.test(window.location.hash || '');
        })()`,
        {
          timeoutMs: 6000,
          label: "mobile settings page opens",
        },
      );
      await session.waitFor(`!document.getElementById('settings-save-btn').disabled`, {
        timeoutMs: 6000,
        label: "loaded mobile Settings can be saved",
      });
      await session.evalJs(`document.getElementById('settings-save-btn').click()`);
      await session.waitFor(
        `document.getElementById('toast-banner').open && document.getElementById('toast-banner').shadowRoot.querySelector('.msg').textContent.includes('Đã lưu cài đặt.') && (window.SakugaFX.calm || (document.getElementById('toast-banner').state === 2 && document.getElementById('toast-banner').sx.settled(1, 5)))`,
        { timeoutMs: 8000, label: "settings save shows settled toast on dedicated Settings page" },
      );
      const settingsPageToastState = await session.evalJs(`(() => {
        const page = document.getElementById('settings-page');
        const toast = document.getElementById('toast-banner');
        const footerStatus = document.getElementById('settings-save-status');
        const closeBtn = toast.shadowRoot.querySelector('.x');
        const closeRect = closeBtn.getBoundingClientRect();
        const hitEl = document.elementFromPoint(closeRect.left + closeRect.width / 2, closeRect.top + closeRect.height / 2);
        return {
          onBody: toast.parentElement === document.body,
          pageVisible: Boolean(page && !page.hidden && page.tagName !== 'DIALOG'),
          toastOpen: Boolean(toast.open),
          toastRole: toast.shadowRoot.querySelector('.msg')?.getAttribute('role') || null,
          toastText: toast.shadowRoot.querySelector('.msg')?.textContent || '',
          footerText: footerStatus?.textContent || '',
          footerRole: footerStatus?.getAttribute('role') || null,
          footerAriaLive: footerStatus?.getAttribute('aria-live') || null,
          closeHitIsToast: hitEl === toast,
          hitTag: hitEl ? hitEl.tagName : null,
          closeRect: { left: closeRect.left, right: closeRect.right, top: closeRect.top, bottom: closeRect.bottom },
          vw: window.innerWidth,
          overlayCount: document.querySelectorAll('canvas.sakuga-fx').length,
        };
      })()`);
      assert.equal(settingsPageToastState.pageVisible, true, "Dedicated #settings-page must be visible (not a <dialog>)");
      assert.equal(settingsPageToastState.onBody, true, "Toast on dedicated Settings page must stay on document.body");
      assert.equal(settingsPageToastState.toastOpen, true);
      assert.equal(settingsPageToastState.toastRole, "status");
      assert.ok(settingsPageToastState.toastText.includes("Đã lưu cài đặt."));
      assert.ok(settingsPageToastState.footerText.includes("Đã lưu cài đặt."));
      assert.equal(settingsPageToastState.footerAriaLive, "off", "Settings footer status must suppress duplicate spoken success when toast announces it");
      assert.equal(settingsPageToastState.footerRole, null, "Settings footer status must drop role='status' on duplicate toast success");
      assert.equal(
        settingsPageToastState.closeHitIsToast,
        true,
        `Toast dismiss button must be clickable on Settings page (hit=${settingsPageToastState.hitTag}, closeRect=${JSON.stringify(settingsPageToastState.closeRect)}, vw=${settingsPageToastState.vw})`,
      );
      assert.ok(settingsPageToastState.overlayCount <= (reducedMotion ? 0 : 1));

      // Dismiss toast via shadow close button, then return from Settings page to Studio.
      await session.evalJs(`document.getElementById('toast-banner').shadowRoot.querySelector('.x').click()`);
      await session.waitFor(`!document.getElementById('toast-banner').open && !window.SakugaFX.isRunning && window.SakugaFX.activeFrames === 0 && window.SakugaFX.activeCount === 0`, {
        timeoutMs: 4000,
        label: "settings page toast closes via dismiss button",
      });
      await session.evalJs(`document.getElementById('setup-close-btn').click()`);
      await session.waitFor(
        `Boolean(document.getElementById('settings-page')?.hidden) && !document.getElementById('studio')?.hidden && !(window.location.hash || '').startsWith('#settings') && document.getElementById('toast-banner').parentElement === document.body`,
        {
          timeoutMs: 4000,
          label: "settings page returns cleanly to Studio with toast on document.body",
        },
      );

      // Real modal <dialog> top-layer toast reparenting on mobile 390px (#create-dialog):
      // toast reparents into open modal <dialog>, remains dismissible in top layer, and returns to document.body on close.
      await session.evalJs(`document.getElementById('create-project-btn').click()`);
      await session.waitFor(`Boolean(document.getElementById('create-dialog')?.open)`, {
        timeoutMs: 5000,
        label: "create modal dialog opens on mobile 390px",
      });
      await session.evalJs(`(() => {
        const toast = document.getElementById('toast-banner');
        toast.setAttribute('tone', 'info');
        toast.show('Thông báo trong hộp thoại');
      })()`);
      await session.waitFor(
        `document.getElementById('toast-banner').open && document.getElementById('toast-banner').shadowRoot.querySelector('.msg').textContent.includes('Thông báo trong hộp thoại') && (window.SakugaFX.calm || (document.getElementById('toast-banner').state === 2 && document.getElementById('toast-banner').sx.settled(1, 5)))`,
        { timeoutMs: 8000, label: "modal dialog shows settled toast inside top layer" },
      );
      const modalToastState = await session.evalJs(`(() => {
        const dialog = document.getElementById('create-dialog');
        const toast = document.getElementById('toast-banner');
        const closeBtn = toast.shadowRoot.querySelector('.x');
        const closeRect = closeBtn.getBoundingClientRect();
        const hitEl = document.elementFromPoint(closeRect.left + closeRect.width / 2, closeRect.top + closeRect.height / 2);
        return {
          inDialog: toast.parentElement === dialog,
          toastOpen: Boolean(toast.open),
          toastRole: toast.shadowRoot.querySelector('.msg')?.getAttribute('role') || null,
          closeHitIsToast: hitEl === toast,
          hitTag: hitEl ? hitEl.tagName : null,
          closeRect: { left: closeRect.left, right: closeRect.right, top: closeRect.top, bottom: closeRect.bottom },
          vw: window.innerWidth,
          overlayCount: document.querySelectorAll('canvas.sakuga-fx').length,
        };
      })()`);
      assert.equal(modalToastState.inDialog, true, "Toast must move inside open modal <dialog> so it stays in top layer and AX tree");
      assert.equal(modalToastState.toastOpen, true);
      assert.equal(modalToastState.toastRole, "status");
      assert.equal(
        modalToastState.closeHitIsToast,
        true,
        `Toast dismiss button must be clickable inside open modal dialog (hit=${modalToastState.hitTag}, closeRect=${JSON.stringify(modalToastState.closeRect)}, vw=${modalToastState.vw})`,
      );
      assert.ok(modalToastState.overlayCount <= (reducedMotion ? 0 : 1));
      await session.evalJs(`document.getElementById('toast-banner').shadowRoot.querySelector('.x').click()`);
      await session.waitFor(`!document.getElementById('toast-banner').open && !window.SakugaFX.isRunning && window.SakugaFX.activeFrames === 0 && window.SakugaFX.activeCount === 0`, {
        timeoutMs: 4000,
        label: "modal toast closes via dismiss button",
      });
      await session.evalJs(`document.getElementById('create-dialog-cancel-btn').click()`);
      await session.waitFor(`!document.getElementById('create-dialog').open && document.getElementById('toast-banner').parentElement === document.body`, {
        timeoutMs: 4000,
        label: "toast returns to document.body when real modal closes",
      });

      // Deterministic default 2.6s hold state-machine check (normal motion) + real-time explicit duration & reentrant show restart.
      if (!reducedMotion) {
        const defaultDurCheck = await session.evalJs(`(() => {
          const toast = document.getElementById('toast-banner');
          toast.removeAttribute('duration');
          toast.setAttribute('tone', 'info');
          window.SakugaFX.paused = true;
          toast.show('Mặc định 2.6 giây');
          let landingPixels = 0;
          for (let i = 0; i < 30; i++) {
            window.SakugaFX.advance(1 / 60);
            const c = window.SakugaFX.canvas;
            if (c && c.width > 0 && c.height > 0) {
              const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
              let nz = 0;
              for (let k = 3; k < d.length; k += 4) if (d[k] > 0) nz += 1;
              if (nz > landingPixels) landingPixels = nz;
            }
          }
          // Advance to ~1.8s total: springs settled, state === 2 still holding
          for (let i = 0; i < 78; i++) window.SakugaFX.advance(1 / 60);
          const midHold = {
            open: Boolean(toast.open),
            state: toast.state,
            springSettled: toast.sx.settled(0.05, 0.2),
            activeFrames: window.SakugaFX.activeFrames,
          };
          // Advance past 2.6s hold + exit shrink + exit puff
          for (let i = 0; i < 140; i++) window.SakugaFX.advance(1 / 60);
          const c = window.SakugaFX.canvas;
          let leftover = 0;
          if (c && c.width > 0 && c.height > 0) {
            const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
            for (let k = 3; k < d.length; k += 4) if (d[k] > 0) leftover += 1;
          }
          window.SakugaFX.paused = false;
          return {
            landingPixels,
            midHold,
            openAfterDefault: Boolean(toast.open),
            stateAfterDefault: toast.state,
            activeFramesAfter: window.SakugaFX.activeFrames,
            activeCountAfter: window.SakugaFX.activeCount,
            isRunningAfter: window.SakugaFX.isRunning,
            leftover,
            overlayCount: document.querySelectorAll('canvas.sakuga-fx').length,
          };
        })()`);
        assert.ok(defaultDurCheck.landingPixels > 0, "Upstream toast must paint landing VFX pixels on shared overlay");
        assert.equal(defaultDurCheck.midHold.open, true, "Toast must stay open during 2.6s hold even after springs settle");
        assert.equal(defaultDurCheck.midHold.state, 2);
        assert.equal(defaultDurCheck.midHold.springSettled, true, "Springs should settle before 2.6s hold ends");
        assert.ok(defaultDurCheck.midHold.activeFrames >= 1, "State-machine hold must stay scheduled while state === 2");
        assert.equal(defaultDurCheck.openAfterDefault, false, "Toast must auto-hide after default 2.6s hold");
        assert.equal(defaultDurCheck.stateAfterDefault, 0);
        assert.equal(defaultDurCheck.activeFramesAfter, 0, "Toast must sleep once back in state === 0");
        assert.equal(defaultDurCheck.activeCountAfter, 0);
        assert.equal(defaultDurCheck.isRunningAfter, false);
        assert.equal(defaultDurCheck.leftover, 0);
        assert.equal(defaultDurCheck.overlayCount, 1);
      }

      // Real-time explicit duration attribute (seconds) + reentrant show restarting duration (both normal & reduced motion).
      await session.evalJs(`(() => {
        const toast = document.getElementById('toast-banner');
        toast.setAttribute('duration', '0.45');
        toast.setAttribute('tone', 'info');
        toast.show('Thông báo một');
      })()`);
      await sleep(260);
      assert.equal(await session.evalJs(`Boolean(document.getElementById('toast-banner').open)`), true, "First toast must still be open before 0.45s");
      await session.evalJs(`document.getElementById('toast-banner').show('Thông báo hai thay thế')`);
      await sleep(300);
      const midReentrant = await session.evalJs(`({
        open: Boolean(document.getElementById('toast-banner').open),
        text: document.getElementById('toast-banner').shadowRoot.querySelector('.msg').textContent,
        canvases: document.querySelectorAll('canvas.sakuga-fx').length,
        isRunning: window.SakugaFX.isRunning,
      })`);
      assert.equal(midReentrant.open, true, "Reentrant show() must restart duration past first message's original expiry");
      assert.equal(midReentrant.text, "Thông báo hai thay thế");
      if (reducedMotion) {
        assert.equal(midReentrant.canvases, 0, "Reduced motion reentrant toast must create 0 canvases");
        assert.equal(midReentrant.isRunning, false, "Reduced motion reentrant toast must run 0 RAF");
      }
      await session.waitFor(`!document.getElementById('toast-banner').open && !window.SakugaFX.isRunning && window.SakugaFX.activeFrames === 0 && window.SakugaFX.activeCount === 0`, {
        timeoutMs: 3000,
        label: "reentrant explicit-duration toast auto-hides and idles cleanly",
      });
      await session.evalJs(`document.getElementById('toast-banner').removeAttribute('duration')`);

      // Live prefers-reduced-motion toggle regression:
      // 1) Normal -> reduced while visible snaps immediately & finishes remaining duration without RAF.
      // 2) Reduced -> normal -> reduced never resets elapsed hold duration (duration=1.2s must close before 1540ms).
      if (!reducedMotion) {
        // Check desktop 1440x900 dock clearance so long toasts never cover Auto Scroll in #listening-dock.
        await session.setViewport({ width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
        await sleep(60);
        const desktopDockClearance = await session.evalJs(`(() => {
          const toast = document.getElementById('toast-banner');
          const box = toast.shadowRoot.querySelector('.toast');
          const dock = document.getElementById('listening-dock');
          window.SakugaFX.paused = true;
          toast.setAttribute('duration', '2.6');
          toast.show('Đã lưu cài đặt. Địa chỉ AI mới sẽ yêu cầu xác nhận gửi dữ liệu trước khi chạy.');
          for (let i = 0; i < 45; i++) window.SakugaFX.advance(1 / 60);
          const boxRect = box.getBoundingClientRect();
          const dockRect = dock.getBoundingClientRect();
          toast.hide();
          for (let i = 0; i < 60; i++) window.SakugaFX.advance(1 / 60);
          // Also check desktop 1440x900 toast WITHOUT dock
          const wasHidden = dock.hidden;
          const hadClass = document.body.classList.contains('has-listening-dock');
          dock.hidden = true;
          document.body.classList.remove('has-listening-dock');
          toast.show('Thông báo desktop không có thanh phát');
          for (let i = 0; i < 45; i++) window.SakugaFX.advance(1 / 60);
          const noDockBoxRect = box.getBoundingClientRect();
          toast.hide();
          for (let i = 0; i < 60; i++) window.SakugaFX.advance(1 / 60);
          dock.hidden = wasHidden;
          document.body.classList.toggle('has-listening-dock', hadClass);
          toast.removeAttribute('duration');
          window.SakugaFX.paused = false;
          return {
            toastBottom: boxRect.bottom,
            dockTop: dockRect.top,
            dockHeight: dockRect.height,
            noDockBottom: noDockBoxRect.bottom,
            vh: window.innerHeight,
          };
        })()`);
        assert.ok(desktopDockClearance.dockHeight > 60, `Expected visible desktop dock height > 60px, got ${desktopDockClearance.dockHeight}`);
        assert.ok(
          desktopDockClearance.toastBottom <= desktopDockClearance.dockTop + 1,
          `Desktop 1440x900 toast must stay above #listening-dock: toast.bottom=${desktopDockClearance.toastBottom} dock.top=${desktopDockClearance.dockTop}`,
        );
        assert.ok(
          desktopDockClearance.noDockBottom <= desktopDockClearance.vh + 1 && desktopDockClearance.vh - desktopDockClearance.noDockBottom <= 48,
          `Desktop 1440x900 toast without dock must sit cleanly near bottom: bottom=${desktopDockClearance.noDockBottom} vh=${desktopDockClearance.vh}`,
        );
        assert.ok(
          desktopDockClearance.noDockBottom > desktopDockClearance.toastBottom + 60,
          `Desktop toast without dock (${desktopDockClearance.noDockBottom}) should sit lower than with dock (${desktopDockClearance.toastBottom})`,
        );

        await session.evalJs(`(() => {
          const toast = document.getElementById('toast-banner');
          toast.setAttribute('duration', '0.5');
          toast.show('Chuyển giảm chuyển động trực tiếp');
        })()`);
        await sleep(90);
        await session.setReducedMotion(true);
        await sleep(40);
        const afterLiveReduce = await session.evalJs(`(() => {
          const toast = document.getElementById('toast-banner');
          const box = toast.shadowRoot.querySelector('.toast');
          return {
            calm: window.SakugaFX.calm,
            isRunning: window.SakugaFX.isRunning,
            activeFrames: window.SakugaFX.activeFrames,
            activeCount: window.SakugaFX.activeCount,
            canvases: document.querySelectorAll('canvas.sakuga-fx').length,
            open: Boolean(toast.open),
            hasOnClass: box.classList.contains('on'),
            transform: box.style.transform,
            text: toast.shadowRoot.querySelector('.msg').textContent,
          };
        })()`);
        assert.equal(afterLiveReduce.calm, true);
        assert.equal(afterLiveReduce.isRunning, false, "Live reduced-motion toggle while toast visible must stop RAF");
        assert.equal(afterLiveReduce.activeFrames, 0);
        assert.equal(afterLiveReduce.activeCount, 0);
        assert.equal(afterLiveReduce.canvases, 0, "Live reduced-motion toggle must remove overlay canvas");
        assert.equal(afterLiveReduce.open, true, "Toast must remain visible after live reduced-motion toggle");
        assert.equal(afterLiveReduce.hasOnClass, true);
        assert.equal(afterLiveReduce.transform, "", "Toast transform must snap cleanly to rest under live reduced motion");
        assert.equal(afterLiveReduce.text, "Chuyển giảm chuyển động trực tiếp");

        await session.waitFor(`!document.getElementById('toast-banner').open && !window.SakugaFX.isRunning && document.querySelectorAll('canvas.sakuga-fx').length === 0`, {
          timeoutMs: 2500,
          label: "live reduced-motion toast finishes remaining duration cleanly without RAF",
        });

        // Reduced -> normal -> reduced must preserve elapsed time (never reset full 1.2s hold).
        const t0 = Date.now();
        await session.evalJs(`(() => {
          const toast = document.getElementById('toast-banner');
          toast.setAttribute('duration', '1.2');
          toast.show('Saved');
        })()`);
        await sleep(410);
        await session.setReducedMotion(false);
        await sleep(295);
        await session.setReducedMotion(true);
        const stillOpenAt750 = await session.evalJs(`Boolean(document.getElementById('toast-banner').open)`);
        assert.equal(stillOpenAt750, true, "Toast with duration=1.2s should still be open around ~750ms after reduced->normal->reduced");
        const remainingTo1540 = Math.max(0, 1540 - (Date.now() - t0));
        if (remainingTo1540 > 0) await sleep(remainingTo1540);
        const afterToggleCycle = await session.evalJs(`({
          open: Boolean(document.getElementById('toast-banner').open),
          isRunning: window.SakugaFX.isRunning,
          canvases: document.querySelectorAll('canvas.sakuga-fx').length,
        })`);
        assert.equal(afterToggleCycle.open, false, "Reduced -> normal -> reduced must not reset duration=1.2s hold (must be closed by 1540ms)");
        assert.equal(afterToggleCycle.isRunning, false);
        assert.equal(afterToggleCycle.canvases, 0);

        await session.evalJs(`document.getElementById('toast-banner').removeAttribute('duration')`);
        await session.setReducedMotion(false);
      }

      // 8) Upstream <sakuga-tabs id="phase-strip"> real browser check:
      //    - Desktop 1440px & Mobile 390px layout (all 5 Vietnamese labels fit including last tab "Ghép", 0 overflow, unclipped focus)
      //    - Real CDP mouse clicks across ALL 5 desktop phase changes at 1440px (including "Gán giọng")
      //      verify stable tab bar width, real painted landing VFX pixels on every phase change, and clean settle
      //    - Real CDP touch tap & keyboard ArrowRight/ArrowLeft/Home/End
      //    - CustomEvent('change') detail {index, value, label}, 1 visible external labelled panel, 0 POST/job/consent
      //    - Quiet programmatic sync (.selected) emits 0 change, clears prior pending without delayed VFX, 0 RAF
      await session.setViewport({ width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
      await sleep(80);

      const phaseTabsDesktop = await session.evalJs(`(() => {
        const strip = document.getElementById('phase-strip');
        const bar = strip.shadowRoot.querySelector('.tabs');
        const tabs = Array.from(strip.shadowRoot.querySelectorAll('button[role="tab"]'));
        const ind = strip.shadowRoot.querySelector('.ind');
        const visiblePanels = Array.from(document.querySelectorAll('#phase-panels .phase-panel')).filter((p) => !p.hidden);
        const activeIdx = strip.selected;
        const activeTab = tabs[activeIdx];
        return {
          tabCount: tabs.length,
          activeIdx,
          activeValue: strip.value,
          barWidth: bar ? Math.round(bar.getBoundingClientRect().width * 10) / 10 : 0,
          indWidth: ind ? ind.getBoundingClientRect().width : 0,
          activeTabWidth: activeTab ? activeTab.getBoundingClientRect().width : 0,
          visiblePanelCount: visiblePanels.length,
          visiblePanelPhase: visiblePanels[0]?.dataset.phase || null,
          visiblePanelLabelledBy: visiblePanels[0]?.getAttribute('aria-labelledby') || null,
          visiblePanelRedundantAriaLabel: visiblePanels[0]?.getAttribute('aria-label') || null,
          headingExists: Boolean(visiblePanels[0]?.getAttribute('aria-labelledby') && document.getElementById(visiblePanels[0].getAttribute('aria-labelledby'))),
          statuses: tabs.map((t) => t.dataset.status || ''),
          isRunning: window.SakugaFX.isRunning,
          activeFrames: window.SakugaFX.activeFrames,
          overflow: document.documentElement.scrollWidth - window.innerWidth,
        };
      })()`);
      assert.equal(phaseTabsDesktop.tabCount, 5);
      assert.equal(phaseTabsDesktop.visiblePanelCount, 1);
      assert.equal(phaseTabsDesktop.visiblePanelPhase, phaseTabsDesktop.activeValue);
      assert.equal(phaseTabsDesktop.headingExists, true, "Visible light-DOM phase panel must be labelled by a real heading element");
      assert.equal(phaseTabsDesktop.visiblePanelRedundantAriaLabel, null, "Rendered panel should use aria-labelledby without redundant aria-label");
      assert.ok(Math.abs(phaseTabsDesktop.indWidth - phaseTabsDesktop.activeTabWidth) <= 6, `Indicator width (${phaseTabsDesktop.indWidth}) must align with active tab (${phaseTabsDesktop.activeTabWidth})`);
      assert.equal(phaseTabsDesktop.isRunning, false, "Phase tabs must stay idle with 0 RAF after resize/sync");
      assert.equal(phaseTabsDesktop.activeFrames, 0);
      assert.ok(phaseTabsDesktop.overflow <= 1, `Desktop overflow=${phaseTabsDesktop.overflow}`);

      // Instrument change events + POST spy
      await session.evalJs(`(() => {
        const strip = document.getElementById('phase-strip');
        window.__tabChangeLog = [];
        window.__tabPostCount = 0;
        window.__origTabFetch = window.fetch;
        window.fetch = function(url, init) {
          if (init && String(init.method || 'GET').toUpperCase() === 'POST') window.__tabPostCount += 1;
          return window.__origTabFetch.apply(this, arguments);
        };
        window.__onPhaseTabChange = (e) => window.__tabChangeLog.push(e.detail);
        strip.addEventListener('change', window.__onPhaseTabChange);
      })()`);

      // Real CDP mouse clicks across ALL 5 desktop phase tabs at 1440px (start from index 0, then click 2 -> 1 -> 3 -> 4 -> 0 -> 2)
      const desktopClickPlan = [
        { idx: 2, value: "assign_voices", label: "Gán giọng" },
        { idx: 1, value: "translate", label: "Dịch" },
        { idx: 3, value: "synthesize_audio", label: "Tạo audio" },
        { idx: 4, value: "merge_export", label: "Ghép" },
        { idx: 0, value: "analyze", label: "Phân tích" },
        { idx: 2, value: "assign_voices", label: "Gán giọng" },
      ];
      for (const step of desktopClickPlan) {
        const pt = await session.evalJs(`(() => {
          const t = document.getElementById('phase-strip').shadowRoot.querySelectorAll('button[role="tab"]')[${step.idx}];
          const r = t.getBoundingClientRect();
          return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
        })()`);
        if (!reducedMotion) {
          await session.evalJs(`window.SakugaFX.paused = true`);
        }
        await session.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: pt.x, y: pt.y, button: "none", buttons: 0 });
        await session.send("Input.dispatchMouseEvent", { type: "mousePressed", x: pt.x, y: pt.y, button: "left", buttons: 1, clickCount: 1 });
        await sleep(20);
        await session.send("Input.dispatchMouseEvent", { type: "mouseReleased", x: pt.x, y: pt.y, button: "left", buttons: 0, clickCount: 1 });
        // Yield microtask/RAF-layout turn so ResizeObserver (if any) runs before stepping frames
        await sleep(25);

        const afterMouseTab = await session.evalJs(`(() => {
          const strip = document.getElementById('phase-strip');
          const bar = strip.shadowRoot.querySelector('.tabs');
          let peakPixels = 0;
          let leftover = 0;
          if (!window.SakugaFX.calm) {
            for (let i = 0; i < 45; i++) {
              window.SakugaFX.advance(1 / 60);
              const c = window.SakugaFX.canvas;
              if (c && c.width > 0 && c.height > 0) {
                const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
                let nz = 0;
                for (let k = 3; k < d.length; k += 4) if (d[k] > 0) nz += 1;
                if (nz > peakPixels) peakPixels = nz;
              }
            }
            for (let i = 0; i < 120; i++) window.SakugaFX.advance(1 / 60);
            const c = window.SakugaFX.canvas;
            if (c && c.width > 0 && c.height > 0) {
              const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
              for (let k = 3; k < d.length; k += 4) if (d[k] > 0) leftover += 1;
            }
            window.SakugaFX.paused = false;
          }
          const visiblePanels = Array.from(document.querySelectorAll('#phase-panels .phase-panel')).filter((p) => !p.hidden).map((p) => p.dataset.phase);
          return {
            selected: strip.selected,
            value: strip.value,
            barWidth: bar ? Math.round(bar.getBoundingClientRect().width * 10) / 10 : 0,
            pending: Boolean(strip.pending),
            visiblePanels,
            lastEvent: window.__tabChangeLog[window.__tabChangeLog.length - 1] || null,
            postCount: window.__tabPostCount,
            consentOpen: Boolean(document.getElementById('consent-dialog')?.open),
            peakPixels,
            leftover,
            canvases: document.querySelectorAll('canvas.sakuga-fx').length,
            isRunning: window.SakugaFX.isRunning,
            activeFrames: window.SakugaFX.activeFrames,
          };
        })()`);
        assert.equal(afterMouseTab.selected, step.idx);
        assert.equal(afterMouseTab.value, step.value);
        assert.ok(Math.abs(afterMouseTab.barWidth - phaseTabsDesktop.barWidth) <= 0.5, `Desktop tab bar width must stay stable across selection (${phaseTabsDesktop.barWidth} -> ${afterMouseTab.barWidth})`);
        assert.equal(afterMouseTab.pending, false);
        assert.deepEqual(afterMouseTab.visiblePanels, [step.value]);
        assert.deepEqual(afterMouseTab.lastEvent, { index: step.idx, value: step.value, label: step.label });
        assert.equal(afterMouseTab.postCount, 0);
        assert.equal(afterMouseTab.consentOpen, false);
        assert.equal(afterMouseTab.isRunning, false);
        assert.equal(afterMouseTab.activeFrames, 0);
        if (reducedMotion) {
          assert.equal(afterMouseTab.canvases, 0, `Reduced motion click on ${step.value} must create 0 canvases`);
        } else {
          assert.ok(afterMouseTab.peakPixels > 0, `Desktop 1440px click to ${step.value} (${step.label}) must paint real landing VFX pixels`);
          assert.equal(afterMouseTab.leftover, 0, `Overlay must clear cleanly after ${step.value} landing VFX`);
          assert.equal(afterMouseTab.canvases, 1, "Must keep single shared overlay canvas");
        }
      }

      // Real CDP keyboard ArrowRight -> End -> Home on <sakuga-tabs>
      await session.evalJs(`document.getElementById('phase-strip').shadowRoot.querySelectorAll('button[role="tab"]')[2].focus()`);
      await dispatchKey(session, "ArrowRight", "ArrowRight", 39);
      await dispatchKey(session, "End", "End", 35);
      await dispatchKey(session, "Home", "Home", 36);
      const afterKeys = await session.evalJs(`(() => {
        const strip = document.getElementById('phase-strip');
        const focusedTab = strip.shadowRoot.activeElement;
        const visiblePanels = Array.from(document.querySelectorAll('#phase-panels .phase-panel')).filter((p) => !p.hidden).map((p) => p.dataset.phase);
        return {
          selected: strip.selected,
          value: strip.value,
          focusedValue: focusedTab?.dataset?.value || null,
          visiblePanels,
          postCount: window.__tabPostCount,
          recentValues: window.__tabChangeLog.slice(-3).map((d) => d.value),
        };
      })()`);
      assert.deepEqual(afterKeys.recentValues, ["synthesize_audio", "merge_export", "analyze"]);
      assert.equal(afterKeys.selected, 0);
      assert.equal(afterKeys.focusedValue, "analyze", "Keyboard navigation must move focus to active shadow tab");
      assert.deepEqual(afterKeys.visiblePanels, ["analyze"]);
      assert.equal(afterKeys.postCount, 0);

      // Explicitly settle the prior keyboard navigation (ArrowRight -> End -> Home) springs,
      // landing VFX, and delayed later(90) puff timers under a paused clock so legitimately
      // landed keyboard particles cannot contaminate the quiet-sync overlay measurement.
      const quietBaseline = await session.evalJs(`(() => {
        const strip = document.getElementById('phase-strip');
        window.SakugaFX.paused = true;
        for (let i = 0; i < 180; i++) {
          window.SakugaFX.advance(1 / 60);
        }
        // Probe internal hasPendingWork() (including later() timers) without running a real RAF frame.
        window.SakugaFX.paused = false;
        const stillHasWork = window.SakugaFX.isRunning;
        window.SakugaFX.paused = true;
        let baselinePixels = 0;
        const c = window.SakugaFX.canvas;
        if (c && c.width > 0 && c.height > 0) {
          const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
          for (let k = 3; k < d.length; k += 4) if (d[k] > 0) baselinePixels += 1;
        }
        return {
          selected: strip.selected,
          pending: Boolean(strip.pending),
          activeFrames: window.SakugaFX.activeFrames,
          activeCount: window.SakugaFX.activeCount,
          stillHasWork,
          baselinePixels,
          isRunning: window.SakugaFX.isRunning,
        };
      })()`);
      assert.equal(quietBaseline.selected, 0);
      assert.equal(quietBaseline.pending, false, "Prior keyboard transition must be settled before quiet-sync check");
      assert.equal(quietBaseline.activeFrames, 0, "No frame callbacks may remain active before quiet-sync check");
      assert.equal(quietBaseline.activeCount, 0, "No live particles may remain before quiet-sync check");
      assert.equal(quietBaseline.stillHasWork, false, "No pending timers or dirty layers may remain before quiet-sync check");
      assert.equal(quietBaseline.baselinePixels, 0, "Global overlay canvas must be completely clean before quiet-sync check");
      assert.equal(quietBaseline.isRunning, false);

      // Quiet programmatic sync (.selected) mid-slide: must clear prior pending, emit 0 change, fire 0 delayed VFX, sleep immediately.
      const quietSyncCheck = await session.evalJs(`(() => {
        const strip = document.getElementById('phase-strip');
        window.SakugaFX.paused = true;
        strip.go(2, false);
        const beforeSameTab = window.__tabChangeLog.length;
        strip.selected = strip.selected;
        const sameTabSettled = !strip.pending && window.__tabChangeLog.length === beforeSameTab;
        strip.go(4, false);
        const eventsAfterGo = window.__tabChangeLog.length;
        strip.selected = 1; // quiet programmatic sync mid-slide!
        const pendingAfterQuiet = Boolean(strip.pending);
        const eventsAfterQuiet = window.__tabChangeLog.length;
        const activeFramesAfterQuiet = window.SakugaFX.activeFrames;
        let delayedPixels = 0;
        for (let i = 0; i < 60; i++) {
          window.SakugaFX.advance(1 / 60);
          const c = window.SakugaFX.canvas;
          if (c && c.width > 0 && c.height > 0) {
            const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
            for (let k = 3; k < d.length; k += 4) if (d[k] > 0) delayedPixels += 1;
          }
        }
        window.SakugaFX.paused = false;
        const indRect = strip.shadowRoot.querySelector('.ind').getBoundingClientRect();
        const tab1Rect = strip.shadowRoot.querySelectorAll('button[role="tab"]')[1].getBoundingClientRect();
        return {
          selected: strip.selected,
          pendingAfterQuiet,
          eventsDeltaOnQuiet: eventsAfterQuiet - eventsAfterGo,
          sameTabSettled,
          activeFramesAfterQuiet,
          delayedPixels,
          indAligned: Math.abs(indRect.width - tab1Rect.width) <= 6 && Math.abs(indRect.left - tab1Rect.left) <= 6,
          isRunning: window.SakugaFX.isRunning,
        };
      })()`);
      assert.equal(quietSyncCheck.selected, 1);
      assert.equal(quietSyncCheck.sameTabSettled, true, "Reselecting the current tab programmatically must settle it quietly");
      assert.equal(quietSyncCheck.pendingAfterQuiet, false, "Quiet .selected sync must clear prior pending landing VFX");
      assert.equal(quietSyncCheck.eventsDeltaOnQuiet, 0, "Quiet .selected sync must NOT emit change");
      assert.equal(quietSyncCheck.activeFramesAfterQuiet, 0, "Quiet .selected sync must stay asleep (0 activeFrames)");
      assert.equal(quietSyncCheck.delayedPixels, 0, "Quiet sync mid-slide must NOT fire delayed landing VFX");
      assert.equal(quietSyncCheck.indAligned, true, "Quiet sync must snap indicator onto target tab immediately");
      assert.equal(quietSyncCheck.isRunning, false);

      // Mobile 390px layout & touch tap on last tab ("Ghép"): all 5 Vietnamese labels fit with 0 overflow & unclipped focus ring!
      await session.setViewport({ width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
      await sleep(100);
      const mobileLastTabPt = await session.evalJs(`(() => {
        const t = document.getElementById('phase-strip').shadowRoot.querySelectorAll('button[role="tab"]')[4];
        const r = t.getBoundingClientRect();
        return { x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2) };
      })()`);
      await session.send("Input.dispatchTouchEvent", {
        type: "touchStart",
        touchPoints: [{ x: mobileLastTabPt.x, y: mobileLastTabPt.y, id: 1, radiusX: 6, radiusY: 6, force: 1 }],
      });
      await sleep(20);
      await session.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      await session.waitFor(`document.getElementById('phase-strip').selected === 4 && !window.SakugaFX.isRunning && window.SakugaFX.activeFrames === 0`, {
        timeoutMs: 4000,
        label: "mobile 390px touch tap activates last tab and settles",
      });

      const mobileTabsLayout = await session.evalJs(`(() => {
        const strip = document.getElementById('phase-strip');
        const bar = strip.shadowRoot.querySelector('.tabs');
        const ind = strip.shadowRoot.querySelector('.ind');
        const tabs = Array.from(strip.shadowRoot.querySelectorAll('button[role="tab"]'));
        tabs[4].focus();
        const barRect = bar.getBoundingClientRect();
        const indRect = ind.getBoundingClientRect();
        const tabRects = tabs.map((t) => {
          const r = t.getBoundingClientRect();
          return {
            value: t.dataset.value,
            text: t.textContent.trim(),
            left: Math.round(r.left * 10) / 10,
            right: Math.round(r.right * 10) / 10,
            top: Math.round(r.top * 10) / 10,
            width: Math.round(r.width * 10) / 10,
            scrollW: t.scrollWidth,
            clientW: t.clientWidth,
          };
        });
        return {
          vw: window.innerWidth,
          overflow: document.documentElement.scrollWidth - window.innerWidth,
          barScrollW: bar.scrollWidth,
          barClientW: bar.clientWidth,
          barLeft: barRect.left,
          barRight: barRect.right,
          indTop: indRect.top,
          indRight: indRect.right,
          lastTabRight: tabRects[4].right,
          tabRects,
          postCount: window.__tabPostCount,
          visiblePanels: Array.from(document.querySelectorAll('#phase-panels .phase-panel')).filter((p) => !p.hidden).map((p) => p.dataset.phase),
        };
      })()`);
      assert.ok(mobileTabsLayout.overflow <= 1, `Mobile 390px page must have 0px horizontal overflow, got ${mobileTabsLayout.overflow}`);
      assert.ok(mobileTabsLayout.barScrollW <= mobileTabsLayout.barClientW + 2, `All 5 tabs must fit inside 390px tab bar without clipping: scrollW=${mobileTabsLayout.barScrollW} clientW=${mobileTabsLayout.barClientW}`);
      assert.ok(mobileTabsLayout.lastTabRight <= mobileTabsLayout.vw - 4, `Last tab "Ghép" (right=${mobileTabsLayout.lastTabRight}) must fit cleanly inside 390px with focus room`);
      assert.ok(mobileTabsLayout.barLeft >= 4, `First tab (left=${mobileTabsLayout.barLeft}) must leave room for unclipped focus ring`);
      assert.ok(mobileTabsLayout.indTop >= 40, `Raised tab indicator top=${mobileTabsLayout.indTop} must not clip above viewport`);
      for (const tr of mobileTabsLayout.tabRects) {
        assert.ok(tr.scrollW <= tr.clientW + 2, `Vietnamese label "${tr.text}" must not truncate at 390px: scrollW=${tr.scrollW} clientW=${tr.clientW}`);
      }
      assert.deepEqual(mobileTabsLayout.visiblePanels, ["merge_export"]);
      assert.equal(mobileTabsLayout.postCount, 0);

      // Restore fetch spy & listener
      await session.evalJs(`(() => {
        const strip = document.getElementById('phase-strip');
        if (window.__onPhaseTabChange) strip.removeEventListener('change', window.__onPhaseTabChange);
        if (window.__origTabFetch) window.fetch = window.__origTabFetch;
      })()`);

      // 6j) Reader empty-state & blocker-bar <sakuga-button> contract regression:
      //     zero nested <button>, style parity with #primary-action-btn, danger blocker styling,
      //     real pointer + keyboard (Enter/Space) callback-once, disabled guard, motion/reduced-motion,
      //     and clean 320px narrow mobile fit with 0 horizontal overflow.
      await session.send("Emulation.setTouchEmulationEnabled", { enabled: false, maxTouchPoints: 1 });
      await session.setViewport({ width: 1280, height: 800, deviceScaleFactor: 1, mobile: false });
      await sleep(80);

      const readerButtonsSetup = await session.evalJs(`(async () => {
        window.__readerCtaCounts = { run: 0, repair: 0, create: 0 };
        const reader = window.StoryAudiobookReader;
        const scrollEl = document.getElementById('reader-scroll');
        if (scrollEl) scrollEl.classList.remove('is-specialty-phase');
        reader.init({
          apiRequest: async () => ({
            reader_revision: 'rev-e2e-btn',
            translation_state: 'none',
            translated_count: 0,
            total_count: 6,
            cards: [],
          }),
          onRunContinue: () => { window.__readerCtaCounts.run += 1; },
          onRepairSpeakers: () => { window.__readerCtaCounts.repair += 1; },
          onOpenCreate: () => { window.__readerCtaCounts.create += 1; },
        });
        await reader.loadChapter({
          projectId: 'e2e-reader-btn',
          chapter: {
            id: 42,
            title: 'Chương thử nghiệm',
            blocker: {
              code: 'dialogue_narrator_speaker',
              message: 'Chương có đoạn thoại gắn nhầm SYS_NARRATOR.',
            },
          },
          detail: { id: 'e2e-reader-btn' },
        });

        const primaryHost = document.getElementById('primary-action-btn');
        const primaryShadow = primaryHost?.shadowRoot?.querySelector('button.btn');
        const emptyHost = document.querySelector('#reader-empty sakuga-button.reader-empty-action-btn');
        const emptyShadow = emptyHost?.shadowRoot?.querySelector('button.btn');
        const blockerHost = document.querySelector('#reader-blocker-bar sakuga-button.reader-blocker-btn');
        const blockerShadow = blockerHost?.shadowRoot?.querySelector('button.btn.alt');

        const pCs = primaryShadow ? getComputedStyle(primaryShadow) : null;
        const eCs = emptyShadow ? getComputedStyle(emptyShadow) : null;
        const bCs = blockerShadow ? getComputedStyle(blockerShadow) : null;
        const eRect = emptyShadow ? emptyShadow.getBoundingClientRect() : null;
        const eBoxRect = document.getElementById('reader-empty').getBoundingClientRect();
        const bRect = blockerShadow ? blockerShadow.getBoundingClientRect() : null;

        return {
          emptyTag: emptyHost?.tagName || null,
          emptyText: emptyHost?.textContent?.trim() || '',
          emptyLightButtons: document.querySelectorAll('#reader-empty sakuga-button button').length,
          emptyShadowButtons: emptyHost?.shadowRoot?.querySelectorAll('button').length ?? 0,
          emptyShadowStyles: emptyHost?.shadowRoot?.querySelectorAll('style').length ?? -1,
          blockerTag: blockerHost?.tagName || null,
          blockerVariant: blockerHost?.getAttribute('variant') || null,
          blockerText: blockerHost?.textContent?.trim() || '',
          blockerLightButtons: document.querySelectorAll('#reader-blocker-bar sakuga-button button').length,
          blockerShadowButtons: blockerHost?.shadowRoot?.querySelectorAll('button').length ?? 0,
          primaryStyle: pCs ? {
            fontFamily: pCs.fontFamily,
            fontStyle: pCs.fontStyle,
            fontWeight: pCs.fontWeight,
            fontSize: pCs.fontSize,
            borderTopWidth: pCs.borderTopWidth,
            borderTopColor: pCs.borderTopColor,
            borderRadius: pCs.borderRadius,
            boxShadow: pCs.boxShadow,
            minHeight: pCs.minHeight,
            padding: pCs.padding,
          } : null,
          emptyStyle: eCs ? {
            fontFamily: eCs.fontFamily,
            fontStyle: eCs.fontStyle,
            fontWeight: eCs.fontWeight,
            fontSize: eCs.fontSize,
            borderTopWidth: eCs.borderTopWidth,
            borderTopColor: eCs.borderTopColor,
            borderRadius: eCs.borderRadius,
            boxShadow: eCs.boxShadow,
            minHeight: eCs.minHeight,
            padding: eCs.padding,
          } : null,
          blockerStyle: bCs ? {
            fontFamily: bCs.fontFamily,
            borderTopColor: bCs.borderTopColor,
            color: bCs.color,
            boxShadow: bCs.boxShadow,
          } : null,
          emptyPt: eRect ? { x: Math.round(eRect.left + eRect.width / 2), y: Math.round(eRect.top + eRect.height / 2) } : null,
          emptyWidth: eRect ? eRect.width : 0,
          emptyBoxInnerWidth: eBoxRect.width - 44,
          blockerPt: bRect ? { x: Math.round(bRect.left + bRect.width / 2), y: Math.round(bRect.top + bRect.height / 2) } : null,
        };
      })()`);

      assert.equal(readerButtonsSetup.emptyTag, "SAKUGA-BUTTON");
      assert.equal(readerButtonsSetup.emptyText, "Tạo sách nói");
      assert.equal(readerButtonsSetup.emptyLightButtons, 0, "Reader empty CTA must never nest light-DOM <button>");
      assert.equal(readerButtonsSetup.emptyShadowButtons, 1, "Reader empty CTA must have exactly 1 shadow <button>");
      assert.equal(readerButtonsSetup.emptyShadowStyles, 0, "Reader empty CTA must keep 0 inline shadow <style> tags");
      assert.equal(readerButtonsSetup.emptyStyle.fontFamily.split(",")[0].trim().replace(/^['"]|['"]$/g, ""), "Nunito");
      assert.equal(readerButtonsSetup.emptyStyle.fontStyle, "italic");
      assert.equal(readerButtonsSetup.emptyStyle.fontWeight, "800");
      assert.equal(readerButtonsSetup.emptyStyle.fontSize, readerButtonsSetup.primaryStyle.fontSize);
      assert.equal(readerButtonsSetup.emptyStyle.borderTopWidth, readerButtonsSetup.primaryStyle.borderTopWidth);
      assert.equal(readerButtonsSetup.emptyStyle.borderTopColor, readerButtonsSetup.primaryStyle.borderTopColor);
      assert.equal(readerButtonsSetup.emptyStyle.borderRadius, readerButtonsSetup.primaryStyle.borderRadius);
      assert.equal(readerButtonsSetup.emptyStyle.boxShadow, readerButtonsSetup.primaryStyle.boxShadow);
      assert.equal(readerButtonsSetup.emptyStyle.minHeight, readerButtonsSetup.primaryStyle.minHeight);
      assert.equal(readerButtonsSetup.emptyStyle.padding, readerButtonsSetup.primaryStyle.padding);
      assert.ok(
        readerButtonsSetup.emptyWidth > 80 && readerButtonsSetup.emptyWidth < readerButtonsSetup.emptyBoxInnerWidth - 20,
        `Reader empty CTA must be content-sized (w=${readerButtonsSetup.emptyWidth}, boxInner=${readerButtonsSetup.emptyBoxInnerWidth})`,
      );

      assert.equal(readerButtonsSetup.blockerTag, "SAKUGA-BUTTON");
      assert.equal(readerButtonsSetup.blockerVariant, "secondary");
      assert.equal(readerButtonsSetup.blockerText, "Sửa người nói chương này");
      assert.equal(readerButtonsSetup.blockerLightButtons, 0, "Reader blocker CTA must never nest light-DOM <button>");
      assert.equal(readerButtonsSetup.blockerShadowButtons, 1, "Reader blocker CTA must have exactly 1 shadow <button>");
      assert.equal(readerButtonsSetup.blockerStyle.fontFamily.split(",")[0].trim().replace(/^['"]|['"]$/g, ""), "Nunito");
      assert.equal(readerButtonsSetup.blockerStyle.borderTopColor, "rgb(220, 38, 38)", "Blocker CTA must preserve danger border");
      assert.equal(readerButtonsSetup.blockerStyle.color, "rgb(220, 38, 38)", "Blocker CTA must preserve danger ink");

      // Real CDP pointer click on empty CTA -> callback fires ONCE + Sakuga motion/reduced-motion works & settles
      await session.evalJs(`window.SakugaFX.paused = true; true`);
      await session.send("Input.dispatchMouseEvent", {
        type: "mousePressed",
        x: readerButtonsSetup.emptyPt.x,
        y: readerButtonsSetup.emptyPt.y,
        button: "left",
        clickCount: 1,
      });
      await session.send("Input.dispatchMouseEvent", {
        type: "mouseReleased",
        x: readerButtonsSetup.emptyPt.x,
        y: readerButtonsSetup.emptyPt.y,
        button: "left",
        clickCount: 1,
      });

      const emptyPointerResult = await session.evalJs(`(() => {
        const emptyHost = document.querySelector('#reader-empty sakuga-button.reader-empty-action-btn');
        const innerBtn = emptyHost.shadowRoot.querySelector('button.btn');
        const invAtHit = innerBtn.classList.contains('inv');
        const hitBg = getComputedStyle(innerBtn).backgroundColor;
        let peakCanvasPixels = 0;
        for (let i = 0; i < 8; i++) {
          window.SakugaFX.advance(1 / 60);
          const c = window.SakugaFX.canvas;
          if (c && c.width > 0 && c.height > 0) {
            const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
            let nz = 0;
            for (let k = 3; k < d.length; k += 4) if (d[k] > 0) nz += 1;
            if (nz > peakCanvasPixels) peakCanvasPixels = nz;
          }
        }
        for (let i = 0; i < 120; i++) window.SakugaFX.advance(1 / 60);
        window.SakugaFX.paused = false;
        return {
          runCount: window.__readerCtaCounts.run,
          invAtHit,
          hitBg,
          settledInv: innerBtn.classList.contains('inv'),
          peakCanvasPixels,
          isRunningAfterSettle: window.SakugaFX.isRunning,
        };
      })()`);
      assert.equal(emptyPointerResult.runCount, 1, "Pointer click on reader empty CTA must invoke callback exactly once");
      assert.equal(emptyPointerResult.isRunningAfterSettle, false);
      if (reducedMotion) {
        assert.equal(emptyPointerResult.peakCanvasPixels, 0, "Reduced motion must draw 0 canvas pixels for reader empty CTA");
        assert.equal(emptyPointerResult.hitBg, "rgb(255, 255, 255)", "Reduced motion must suppress .inv flash on reader empty CTA");
      } else {
        assert.equal(emptyPointerResult.invAtHit, true, "Reader empty CTA must trigger impact .inv frame");
        assert.equal(emptyPointerResult.settledInv, false, "Reader empty CTA .inv frame must clear after impact");
        assert.ok(emptyPointerResult.peakCanvasPixels > 0, "Reader empty CTA must paint Sakuga pixels on click");
      }

      // Keyboard focus delegation + Enter + Space each invoke callback ONCE
      const focusDelegated = await session.evalJs(`(() => {
        const emptyHost = document.querySelector('#reader-empty sakuga-button.reader-empty-action-btn');
        emptyHost.focus();
        return document.activeElement === emptyHost && emptyHost.shadowRoot.activeElement === emptyHost.shadowRoot.querySelector('button.btn');
      })()`);
      assert.equal(focusDelegated, true, "focus() on reader empty <sakuga-button> must delegate to shadow <button>");
      await session.send("Input.dispatchKeyEvent", { type: "keyDown", key: "Enter", code: "Enter", text: "\r", unmodifiedText: "\r", windowsVirtualKeyCode: 13, nativeVirtualKeyCode: 13 });
      await session.send("Input.dispatchKeyEvent", { type: "keyUp", key: "Enter", code: "Enter", windowsVirtualKeyCode: 13, nativeVirtualKeyCode: 13 });
      await session.send("Input.dispatchKeyEvent", { type: "keyDown", key: " ", code: "Space", text: " ", unmodifiedText: " ", windowsVirtualKeyCode: 32, nativeVirtualKeyCode: 32 });
      await session.send("Input.dispatchKeyEvent", { type: "keyUp", key: " ", code: "Space", windowsVirtualKeyCode: 32, nativeVirtualKeyCode: 32 });

      // Real CDP pointer click on blocker CTA -> callback fires ONCE
      await session.send("Input.dispatchMouseEvent", {
        type: "mousePressed",
        x: readerButtonsSetup.blockerPt.x,
        y: readerButtonsSetup.blockerPt.y,
        button: "left",
        clickCount: 1,
      });
      await session.send("Input.dispatchMouseEvent", {
        type: "mouseReleased",
        x: readerButtonsSetup.blockerPt.x,
        y: readerButtonsSetup.blockerPt.y,
        button: "left",
        clickCount: 1,
      });

      const afterKbAndBlocker = await session.evalJs(`(() => {
        const emptyHost = document.querySelector('#reader-empty sakuga-button.reader-empty-action-btn');
        const blockerHost = document.querySelector('#reader-blocker-bar sakuga-button.reader-blocker-btn');
        const beforeDisabledRun = window.__readerCtaCounts.run;
        const beforeDisabledRepair = window.__readerCtaCounts.repair;
        emptyHost.disabled = true;
        blockerHost.setAttribute('disabled', '');
        const emptyInnerDisabled = Boolean(emptyHost.shadowRoot.querySelector('button.btn').disabled);
        const blockerInnerDisabled = Boolean(blockerHost.shadowRoot.querySelector('button.btn.alt').disabled);
        emptyHost.click();
        emptyHost.dispatchEvent(new MouseEvent('click', { bubbles: true, composed: true }));
        blockerHost.click();
        blockerHost.dispatchEvent(new MouseEvent('click', { bubbles: true, composed: true }));
        const afterDisabledRun = window.__readerCtaCounts.run;
        const afterDisabledRepair = window.__readerCtaCounts.repair;
        emptyHost.disabled = false;
        blockerHost.removeAttribute('disabled');
        return {
          beforeDisabledRun,
          beforeDisabledRepair,
          emptyInnerDisabled,
          blockerInnerDisabled,
          afterDisabledRun,
          afterDisabledRepair,
        };
      })()`);
      assert.equal(afterKbAndBlocker.beforeDisabledRun, 3, "Pointer (1) + Enter (1) + Space (1) must yield exactly 3 run callbacks");
      assert.equal(afterKbAndBlocker.beforeDisabledRepair, 1, "Pointer click on blocker CTA must invoke repair callback exactly once");
      assert.equal(afterKbAndBlocker.emptyInnerDisabled, true, "Disabled host must disable shadow button on empty CTA");
      assert.equal(afterKbAndBlocker.blockerInnerDisabled, true, "Disabled host must disable shadow button on blocker CTA");
      assert.equal(afterKbAndBlocker.afterDisabledRun, 3, "Disabled empty CTA must fire 0 callbacks");
      assert.equal(afterKbAndBlocker.afterDisabledRepair, 1, "Disabled blocker CTA must fire 0 callbacks");

      // Narrow 320px mobile width check: empty CTA & blocker CTA both fit with 0 horizontal overflow
      await session.setViewport({ width: 320, height: 640, deviceScaleFactor: 2, mobile: true });
      await sleep(80);
      const narrow320 = await session.evalJs(`(() => {
        const emptyBox = document.getElementById('reader-empty');
        const emptyBtn = emptyBox.querySelector('sakuga-button.reader-empty-action-btn').shadowRoot.querySelector('button.btn');
        const blockerBar = document.getElementById('reader-blocker-bar');
        const blockerBtn = blockerBar.querySelector('sakuga-button.reader-blocker-btn').shadowRoot.querySelector('button.btn.alt');
        const eBoxR = emptyBox.getBoundingClientRect();
        const eBtnR = emptyBtn.getBoundingClientRect();
        const bBarR = blockerBar.getBoundingClientRect();
        const bBtnR = blockerBtn.getBoundingClientRect();
        return {
          vw: window.innerWidth,
          overflow: document.documentElement.scrollWidth - window.innerWidth,
          emptyBtnWidth: eBtnR.width,
          emptyBtnRight: eBtnR.right,
          emptyBoxRight: eBoxR.right,
          blockerBtnRight: bBtnR.right,
          blockerBarRight: bBarR.right,
        };
      })()`);
      assert.equal(narrow320.vw, 320);
      assert.ok(narrow320.overflow <= 1, `320px mobile must have <= 1px overflow, got ${narrow320.overflow}`);
      assert.ok(narrow320.emptyBtnRight <= narrow320.emptyBoxRight, `Empty CTA overflows box at 320px: ${JSON.stringify(narrow320)}`);
      assert.ok(narrow320.blockerBtnRight <= narrow320.blockerBarRight, `Blocker CTA overflows bar at 320px: ${JSON.stringify(narrow320)}`);

      // Wait for any trailing spring/effects to settle cleanly before error assertion
      await session.waitFor(`!window.SakugaFX.isRunning && window.SakugaFX.activeFrames === 0`, {
        timeoutMs: 4000,
        label: "reader CTA effects settle cleanly",
      });

      session.assertNoErrors(modeLabel);
    },
  );
}

(async () => {
  await runSakugaCheck({ reducedMotion: false });
  await runSakugaCheck({ reducedMotion: true });
  console.log("CHROME_SAKUGA_OK");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
