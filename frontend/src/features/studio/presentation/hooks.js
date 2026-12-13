import { useEffect, useLayoutEffect, useRef } from "react";

const useIsomorphicLayoutEffect =
  typeof window !== "undefined" && typeof document !== "undefined"
    ? useLayoutEffect
    : useEffect;

/**
 * Compose React refs (object refs and React 19 callback refs with optional cleanups)
 * into a single callback ref.
 */
export function composeRefs(...refs) {
  const active = refs.filter(Boolean);
  if (active.length === 0) return undefined;
  if (active.length === 1) return active[0];
  return (node) => {
    const cleanups = [];
    for (const ref of active) {
      if (typeof ref === "function") {
        const cleanup = ref(node);
        if (typeof cleanup === "function") {
          cleanups.push(cleanup);
        }
      } else if (ref && typeof ref === "object" && "current" in ref) {
        ref.current = node;
      }
    }
    if (cleanups.length === 0) return undefined;
    return () => {
      for (const cleanup of cleanups) {
        cleanup();
      }
      for (const ref of active) {
        if (ref && typeof ref === "object" && "current" in ref) {
          ref.current = null;
        }
      }
    };
  };
}

/**
 * Synchronize `<sakuga-select>` (or native `<select>`) shadow options mirror,
 * value, selectedIndex, and disabled property after React commits `<option>` children.
 *
 * When `syncVersion` is provided (e.g. for user-editable draft selects like
 * `#edition-source-select`), `.value` is only overwritten when `syncVersion`
 * advances so local user selection is never clobbered.
 */
export function useSakugaSelectSync(
  ref,
  { value = "", disabled = false, options = null, syncVersion = null } = {},
) {
  const lastSyncVersionRef = useRef(null);

  useIsomorphicLayoutEffect(() => {
    const el = ref && ref.current;
    if (!el) return;
    if (el._bridge && typeof el._bridge.syncOptionsIfNeeded === "function") {
      el._bridge.syncOptionsIfNeeded(false);
    } else if (typeof el._syncOptionsIfNeeded === "function") {
      el._syncOptionsIfNeeded();
    }
    const hasPendingOptions = Boolean(
      el._bridge && typeof el._bridge.isOptionsCommitPending === "function"
        ? el._bridge.isOptionsCommitPending()
        : el._state && (el._state.pendingReconcile || !el._bridge),
    );
    const shouldSyncValue =
      syncVersion === null ||
      syncVersion === undefined ||
      lastSyncVersionRef.current !== syncVersion;
    if (shouldSyncValue) {
      if (syncVersion !== null && syncVersion !== undefined) {
        lastSyncVersionRef.current = syncVersion;
      }
      const desiredVal = value === null || value === undefined ? "" : String(value);
      // Assigning an empty value selects a real placeholder when the list has one.
      if (hasPendingOptions || el.value !== desiredVal || desiredVal === "") {
        el.value = desiredVal;
      }
    }
    if ("disabled" in el) {
      el.disabled = Boolean(disabled);
    }
  }, [ref, value, disabled, options, syncVersion]);
}

/**
 * Synchronize `<sakuga-toggle>` `.checked` property after React commits.
 */
export function useSakugaToggleSync(ref, checked) {
  useIsomorphicLayoutEffect(() => {
    const el = ref && ref.current;
    if (!el) return;
    const desired = Boolean(checked);
    if (Boolean(el.checked) !== desired) {
      el.checked = desired;
    }
  }, [ref, checked]);
}

/**
 * Synchronize `<sakuga-button>` / `<sakuga-studio-button>` `.disabled` property
 * (and attribute) after React commits.
 */
export function useSakugaButtonSync(ref, disabled) {
  useIsomorphicLayoutEffect(() => {
    const el = ref && ref.current;
    if (!el) return;
    const isOff = Boolean(disabled);
    if ("disabled" in el) {
      el.disabled = isOff;
    } else if (typeof el.toggleAttribute === "function") {
      el.toggleAttribute("disabled", isOff);
    }
  }, [ref, disabled]);
}

/**
 * Synchronize `<sakuga-tabs>` shadow DOM tablist & tab button ARIA/part/status/title
 * metadata and `selected` index whenever the declarative `phases` slice updates.
 */
export function useSakugaTabsSync(
  ref,
  {
    visible = false,
    stripLabel = "Tiến trình 5 bước",
    selectedIndex = 0,
    selectionSyncToken = 0,
    tabs = [],
    panelRefs = null,
  } = {},
) {
  const lastTokenRef = useRef(-1);
  const lastElementRef = useRef(null);

  useIsomorphicLayoutEffect(() => {
    const el = ref && ref.current;
    if (!el || !visible) return;
    const replaced = lastElementRef.current !== el;
    lastElementRef.current = el;

    if (typeof el.getAttribute === "function" && el.getAttribute("label") !== stripLabel) {
      el.setAttribute("label", stripLabel);
    }

    const byValue = new Map();
    for (const tab of Array.isArray(tabs) ? tabs : []) {
      if (tab && tab.value) {
        byValue.set(tab.value, tab);
      }
    }

    let labelChanged = false;
    const sr = el.shadowRoot;
    if (sr && typeof sr.querySelector === "function") {
      const tablist = sr.querySelector('[role="tablist"]');
      if (tablist && typeof tablist.setAttribute === "function") {
        tablist.setAttribute("aria-label", stripLabel);
      }
      const tabBtns =
        typeof sr.querySelectorAll === "function"
          ? sr.querySelectorAll('button[role="tab"]')
          : [];
      for (const tabBtn of tabBtns) {
        const pid = (tabBtn.dataset && tabBtn.dataset.value) || "";
        const spec = byValue.get(pid) || null;
        if (!spec) continue;
        if (spec.label && tabBtn.textContent !== spec.label) {
          tabBtn.textContent = spec.label;
          labelChanged = true;
        }
        if (tabBtn.dataset) {
          tabBtn.dataset.status = spec.visualStatus || "pending";
        }
        tabBtn.setAttribute("part", `tab status-${spec.visualStatus || "pending"}`);
        if (spec.ariaLabel) {
          tabBtn.setAttribute("aria-label", spec.ariaLabel);
        }
        if (spec.title) {
          tabBtn.title = spec.title;
        }
        const panelEl = panelRefs && panelRefs.current ? panelRefs.current[pid] : null;
        if (panelEl && "ariaControlsElements" in tabBtn) {
          try {
            tabBtn.ariaControlsElements = [panelEl];
          } catch (_err) {
            // Ignore browsers without cross-root ARIA element reflection.
          }
        }
      }
    }

    const safeIdx = Math.max(0, Number(selectedIndex) || 0);
    const tokenAdvanced = lastTokenRef.current !== selectionSyncToken;
    lastTokenRef.current = selectionSyncToken;

    if ((replaced || tokenAdvanced) && el.selected !== safeIdx) {
      el.selected = safeIdx;
    } else if (labelChanged && typeof el.go === "function") {
      const curIdx = el.selected;
      if (Number.isInteger(curIdx) && curIdx >= 0) {
        el.go(curIdx, true);
      }
    }
  }, [ref, visible, stripLabel, selectedIndex, selectionSyncToken, tabs, panelRefs]);
}

/**
 * Keep an already-completed `<sakuga-progress>` done badge text in sync when
 * `doneLabel` changes (e.g. live locale switch).
 */
export function useSakugaProgressLabelSync(ref, { label = "", doneLabel = "" } = {}) {
  useIsomorphicLayoutEffect(() => {
    const prog = ref && ref.current;
    if (!prog) return;
    if (label && typeof prog.getAttribute === "function" && prog.getAttribute("label") !== label) {
      prog.setAttribute("label", label);
    }
    if (
      doneLabel &&
      typeof prog.getAttribute === "function" &&
      prog.getAttribute("done-label") !== doneLabel
    ) {
      prog.setAttribute("done-label", doneLabel);
    }
    if (doneLabel && prog.done && prog.pct && prog.pct.textContent !== doneLabel) {
      prog.lastPct = doneLabel;
      prog.pct.textContent = doneLabel;
    }
  }, [ref, label, doneLabel]);
}

/**
 * Synchronize DOM `el.inert` property for mobile drawer background isolation.
 */
export function useInertSync(ref, inert) {
  useIsomorphicLayoutEffect(() => {
    const el = ref && ref.current;
    if (!el) return;
    try {
      el.inert = Boolean(inert);
    } catch (_err) {
      // Ignore stub DOMs that disallow inert assignment.
    }
  }, [ref, inert]);
}

/**
 * Keep an uncontrolled text `<input>` synced to server resets when `syncVersion`
 * advances, without disrupting live typing or selection ranges.
 */
export function useServerSyncedInput(ref, { value = "", syncVersion = 0 } = {}) {
  const lastVersionRef = useRef(0);

  useIsomorphicLayoutEffect(() => {
    const el = ref && ref.current;
    if (!el) return;
    if (lastVersionRef.current !== syncVersion) {
      lastVersionRef.current = syncVersion;
      const desired = value === null || value === undefined ? "" : String(value);
      if (el.value !== desired) {
        el.value = desired;
      }
    }
  }, [ref, value, syncVersion]);
}
