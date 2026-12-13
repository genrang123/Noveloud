import React from "react";

function PhaseRerunIcon() {
  return (
    <svg
      viewBox="0 0 24 24"
      width="14"
      height="14"
      className="phase-panel-rerun-icon"
      aria-hidden="true"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d="M21 12a9 9 0 1 1-2.64-6.36L21 8" />
      <path d="M21 3v5h-5" />
    </svg>
  );
}

export function WorkspacePhasePanel({
  phaseId = "",
  headingId = "",
  headingText = "",
  visualStatus = "pending",
  badgeText = "",
  countsText = "",
  detailText = "",
  rerunAction = null,
  onRerun,
  fromPhaseAction = null,
  onRerunFromPhase,
}) {
  const detailClass =
    "phase-panel-detail" +
    (visualStatus === "uncertain" ? " is-danger" : "") +
    (visualStatus === "blocked" ? " is-alert" : "");

  return (
    <>
      <div className="phase-panel-main">
        <div className="phase-panel-head">
          <span id={headingId} className="phase-panel-title">
            {headingText}
          </span>
          <span className={`phase-panel-badge is-${visualStatus}`}>
            {badgeText}
          </span>
          {countsText ? (
            <span className="phase-panel-counts">{countsText}</span>
          ) : null}
        </div>
        {detailText ? <div className={detailClass}>{detailText}</div> : null}
      </div>

      <div className="phase-panel-actions">
        <sakuga-action variant="ghost" size="xs">
          <button
            type="button"
            className="phase-panel-btn phase-panel-rerun-btn"
            data-action-kind="rerun"
            data-phase={phaseId}
            disabled={Boolean(rerunAction && rerunAction.disabled)}
            aria-label={rerunAction ? rerunAction.label : ""}
            title={rerunAction ? rerunAction.title : ""}
            onClick={onRerun}
          >
            <PhaseRerunIcon />
            {rerunAction?.text}
          </button>
        </sakuga-action>
        {fromPhaseAction ? (
          <sakuga-action variant="ghost" size="xs" className="phase-panel-from-phase-action">
            <button
              type="button"
              className="phase-panel-btn phase-panel-from-phase-btn"
              data-action-kind="rerun-from-phase"
              data-phase={phaseId}
              disabled={Boolean(fromPhaseAction.disabled)}
              aria-label={fromPhaseAction.ariaLabel}
              title={fromPhaseAction.title}
              onClick={onRerunFromPhase}
            >
              {fromPhaseAction.text}
            </button>
          </sakuga-action>
        ) : null}
      </div>
    </>
  );
}
