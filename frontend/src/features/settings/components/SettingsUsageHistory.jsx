import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  formatEditionLanguageLabel,
  useI18n,
} from "../../../i18n/index.jsx";
import { useSettingsSession } from "../presentation/index.js";
import { requestFailureLabel, requestTiming } from "../../requestIssues.js";

const PAGE_LIMIT = 30;

const PHASE_SEQUENCE = [
  "analyze",
  "translate",
  "assign_voices",
  "synthesize_audio",
  "merge_export",
  "probe",
];

const PHASE_LABEL_KEYS = Object.freeze({
  analyze: "1. Phân tích",
  translate: "2. Dịch kịch bản",
  assign_voices: "3. Gán giọng đọc",
  synthesize_audio: "4. Tạo audio chương",
  merge_export: "5. Ghép & xuất MP3",
  probe: "Thử kết nối AI",
});

const RUN_STATUS_META = Object.freeze({
  running: { key: "Đang chạy", pillClass: "state-pill state-running" },
  paused: { key: "Đã tạm dừng", pillClass: "state-pill state-uncertain" },
  completed: { key: "Hoàn tất", pillClass: "state-pill state-current" },
  error: { key: "Thất bại", pillClass: "state-pill state-error" },
  uncertain: { key: "Chờ xác nhận", pillClass: "state-pill state-uncertain" },
  skipped: { key: "Đã bỏ qua", pillClass: "state-pill" },
  interrupted: { key: "Bị gián đoạn", pillClass: "state-pill state-uncertain" },
});

const ATTEMPT_STATUS_META = Object.freeze({
  ok: { key: "Hợp lệ", pillClass: "state-pill state-current" },
  error: { key: "Thất bại", pillClass: "state-pill state-error" },
  uncertain: { key: "Chờ xác nhận", pillClass: "state-pill state-uncertain" },
  cancelled: { key: "Đã hủy", pillClass: "state-pill" },
  invalid: { key: "Không hợp lệ", pillClass: "state-pill state-error" },
});

const MODE_LABEL_KEYS = Object.freeze({
  continue: "Chế độ tiếp tục",
  single: "Chạy riêng bước",
  rerun_all: "Chạy lại toàn bộ",
  from_phase: "Chạy lại từ bước đã chọn",
  probe: "Chạy thăm dò",
});

function isFiniteNum(value) {
  return typeof value === "number" && Number.isFinite(value);
}

function shortJobId(jobId) {
  const raw = String(jobId || "");
  return raw.length > 10 ? raw.slice(0, 8) : raw;
}

function formatPhaseLabel(phase, t) {
  if (!phase) return t("Không rõ");
  const key = PHASE_LABEL_KEYS[phase];
  return key ? t(key) : String(phase);
}

function formatRunStatus(status, t) {
  const meta = RUN_STATUS_META[status];
  if (!meta) return { label: status ? String(status) : t("Không rõ"), pillClass: "state-pill" };
  return { label: t(meta.key), pillClass: meta.pillClass };
}

function formatAttemptStatus(attempt, t) {
  if (attempt && attempt.sent === false) {
    return { label: t("Chưa gửi"), pillClass: "state-pill" };
  }
  const status = attempt && attempt.status;
  if (!status) return { label: t("Không rõ"), pillClass: "state-pill" };
  const meta = ATTEMPT_STATUS_META[status];
  if (!meta) return { label: String(status), pillClass: "state-pill" };
  return { label: t(meta.key), pillClass: meta.pillClass };
}

function formatModeLabel(run, t) {
  const baseKey = run && MODE_LABEL_KEYS[run.mode];
  const base = baseKey ? t(baseKey) : (run && run.mode ? String(run.mode) : t("Không rõ"));
  return run && run.rerun && !["rerun_all", "from_phase"].includes(run.mode)
    ? `${base} · ${t("Chạy lại")}` : base;
}

function formatRunBookTitle(run, t) {
  if (!run) return t("Không rõ dự án");
  if (run.project_title) return run.project_title;
  if (run.project_id) return run.project_id;
  if (run.mode === "probe") return t("Kiểm tra kết nối AI");
  return t("Không rõ dự án");
}

function formatTimestamp(iso, dateFn) {
  if (!iso) return "—";
  const parsed = Date.parse(iso);
  if (!Number.isFinite(parsed)) return String(iso);
  return dateFn(parsed, { dateStyle: "short", timeStyle: "medium" });
}

function formatRunDuration(run, numberFn) {
  // Wall time between a paused job and its continuation is not production work.
  return formatDurationMs(run.duration_ms, isFiniteNum(run.job_count) ? null : run.started_at, run.finished_at, numberFn);
}

function formatDurationMs(ms, startedAt, finishedAt, numberFn) {
  let resolved = isFiniteNum(ms) ? ms : null;
  if (resolved === null && startedAt && finishedAt) {
    const startMs = Date.parse(startedAt);
    const endMs = Date.parse(finishedAt);
    if (Number.isFinite(startMs) && Number.isFinite(endMs) && endMs >= startMs) {
      resolved = endMs - startMs;
    }
  }
  if (resolved === null || resolved < 0) return "";
  if (resolved < 1000) return `${numberFn(Math.round(resolved))} ms`;
  const totalSec = resolved / 1000;
  if (totalSec < 60) {
    return `${numberFn(totalSec, { maximumFractionDigits: 1 })}s`;
  }
  const mins = Math.floor(Math.round(totalSec) / 60);
  const secs = Math.round(totalSec) % 60;
  return `${numberFn(mins)}m ${numberFn(secs)}s`;
}

function formatCompactChars(chars, numberFn) {
  if (!isFiniteNum(chars)) return "—";
  if (chars >= 10000) {
    return `${numberFn(chars / 1000, { maximumFractionDigits: 1 })}k`;
  }
  return numberFn(chars);
}

function formatSizeSummary(attempt, t, numberFn) {
  if (!attempt) return { primary: "—", secondary: "", title: "" };
  const hasPayload = isFiniteNum(attempt.payload_chars);
  const hasInstr = isFiniteNum(attempt.instruction_chars);
  const hasSchema = isFiniteNum(attempt.schema_chars);
  const sizeObj =
    attempt.payload_sizes && typeof attempt.payload_sizes === "object"
      ? attempt.payload_sizes
      : null;

  const tooltipParts = [];
  if (hasPayload) tooltipParts.push(`${t("Dữ liệu gửi")}: ${numberFn(attempt.payload_chars)}`);
  if (hasInstr) tooltipParts.push(`${t("Chỉ dẫn")}: ${numberFn(attempt.instruction_chars)}`);
  if (hasSchema) tooltipParts.push(`${t("Lược đồ")}: ${numberFn(attempt.schema_chars)}`);
  if (sizeObj) {
    for (const [k, v] of Object.entries(sizeObj)) {
      if (isFiniteNum(v)) tooltipParts.push(`${k}: ${numberFn(v)}`);
    }
  }

  const subParts = [];
  if (hasInstr) subParts.push(`sys ${formatCompactChars(attempt.instruction_chars, numberFn)}`);
  if (hasSchema) subParts.push(`sch ${formatCompactChars(attempt.schema_chars, numberFn)}`);

  return {
    primary: hasPayload ? `${formatCompactChars(attempt.payload_chars, numberFn)} ${t("ký tự")}` : "—",
    secondary: subParts.join(" · "),
    title: tooltipParts.join(" | "),
  };
}

function classifyMetrics(metrics) {
  const m = metrics || {};
  const requests = Number(m.requests || 0);
  const unsent = Number(m.unsent || 0);
  const missing = Number(m.missing || 0);
  const incoming = isFiniteNum(m.incoming) ? m.incoming : 0;
  const outgoing = isFiniteNum(m.outgoing) ? m.outgoing : 0;
  const total = isFiniteNum(m.total) ? m.total : incoming + outgoing;
  const isLocalZero = requests === 0 && unsent === 0;
  const allMissing = requests > 0 && missing >= requests && incoming === 0 && outgoing === 0 && total === 0;
  const partialMissing = missing > 0 && !allMissing;
  return {
    requests,
    unsent,
    missing,
    incoming,
    outgoing,
    total,
    reasoning: isFiniteNum(m.reasoning_tokens) ? m.reasoning_tokens : null,
    cached: isFiniteNum(m.cached_tokens) ? m.cached_tokens : null,
    isLocalZero,
    allMissing,
    partialMissing,
  };
}

function buildScopeChips(run, t, locale) {
  const chips = [];
  if (run.target_language) {
    const langLabel = formatEditionLanguageLabel(run.target_language, { t, locale });
    if (langLabel) chips.push({ key: "lang", text: langLabel });
  }
  if (run.volume_id !== null && run.volume_id !== undefined) {
    chips.push({ key: "vol", text: t("Tập {id}", { id: run.volume_id }) });
  }
  if (run.chapter_id !== null && run.chapter_id !== undefined) {
    chips.push({ key: "ch", text: t("Chương {id}", { id: run.chapter_id }) });
  }
  if (run.run_number !== null && run.run_number !== undefined) {
    chips.push({
      key: "edition-run",
      text: t("Phiên bản sách #{run}", { run: run.run_number }),
      className: "usage-history-chip is-edition",
    });
  }
  chips.push({
    key: "job",
    text: t(isFiniteNum(run.job_count) ? "Lần sản xuất #{id}" : "Lần chạy #{id}", { id: shortJobId(run.job_id) }),
    title: run.job_id,
    className: "usage-history-chip is-job mono-data",
  });
  if (isFiniteNum(run.job_count)) {
    chips.push({ key: "jobs", text: t("{count} lần thực thi", { count: run.job_count }) });
  }
  return chips;
}

function formatAttemptTarget(attempt, t) {
  const parts = [];
  if (attempt.chapter !== null && attempt.chapter !== undefined) {
    if (attempt.volume_id != null) parts.push(t("Tập {id}", { id: attempt.volume_id }));
    parts.push(attempt.chapter_title || t("Chương {id}", { id: attempt.chapter }));
    if (attempt.chapter_title) parts.push(`ID ${attempt.chapter}`);
  }
  if (attempt.batch_index !== null && attempt.batch_index !== undefined) {
    const batchText =
      attempt.batch_count !== null && attempt.batch_count !== undefined
        ? t("Nhóm {index}/{total}", { index: attempt.batch_index, total: attempt.batch_count })
        : t("Nhóm {index}", { index: attempt.batch_index });
    parts.push(batchText);
  } else if (attempt.unit !== null && attempt.unit !== undefined) {
    parts.push(t("Đơn vị {unit}", { unit: attempt.unit }));
  }
  return parts.length > 0 ? parts.join(" · ") : "—";
}

function buildComparePhaseRows(detailA, detailB) {
  const phasesA = new Map();
  for (const p of (detailA && detailA.phases) || []) {
    if (p && p.phase) phasesA.set(p.phase, p);
  }
  const phasesB = new Map();
  for (const p of (detailB && detailB.phases) || []) {
    if (p && p.phase) phasesB.set(p.phase, p);
  }
  const seen = new Set();
  const ordered = [];
  for (const phaseId of PHASE_SEQUENCE) {
    if (phasesA.has(phaseId) || phasesB.has(phaseId)) {
      seen.add(phaseId);
      ordered.push(phaseId);
    }
  }
  for (const phaseId of [...phasesA.keys(), ...phasesB.keys()]) {
    if (!seen.has(phaseId)) {
      seen.add(phaseId);
      ordered.push(phaseId);
    }
  }
  return ordered.map((phaseId) => ({
    phase: phaseId,
    a: phasesA.get(phaseId) || null,
    b: phasesB.get(phaseId) || null,
  }));
}

function formatRunSelectorOption(run, t, dateFn, locale) {
  const title = formatRunBookTitle(run, t);
  const scopeParts = [];
  if (run.target_language) {
    scopeParts.push(formatEditionLanguageLabel(run.target_language, { t, locale }));
  }
  if (run.run_number !== null && run.run_number !== undefined) {
    scopeParts.push(t("Phiên bản sách #{run}", { run: run.run_number }));
  }
  scopeParts.push(t(isFiniteNum(run.job_count) ? "Lần sản xuất #{id}" : "Lần chạy #{id}", { id: shortJobId(run.job_id) }));
  scopeParts.push(formatModeLabel(run, t));
  const statusInfo = formatRunStatus(run.status, t);
  const when = formatTimestamp(run.started_at, dateFn);
  return `${title} (${scopeParts.join(" · ")}) · ${statusInfo.label} · ${when}`;
}

/** Render a single metric cell while keeping missing counts and local 0 distinct. */
function MetricValue({ metrics, field, t, numberFn }) {
  const info = classifyMetrics(metrics);
  if (info.isLocalZero) {
    return (
      <span className="usage-history-muted" title={t("Bước chạy cục bộ, 0 yêu cầu AI")}>
        —
      </span>
    );
  }
  if (field === "reasoning_tokens" || field === "cached_tokens") {
    const val = field === "reasoning_tokens" ? info.reasoning : info.cached;
    if (val === null) {
      return (
        <span className="usage-history-muted" title={t("Không báo cáo")}>
          —
        </span>
      );
    }
    const reported = field === "reasoning_tokens" ? metrics.reasoning_reported : metrics.cached_reported;
    const omitted = info.requests - reported;
    return (
      <span>
        {numberFn(val)}
        {omitted > 0 && (
          <abbr className="usage-history-partial-mark" title={t("{count} yêu cầu thiếu số liệu", { count: omitted })}>*</abbr>
        )}
      </span>
    );
  }
  if (info.allMissing) {
    return (
      <span
        className="usage-history-missing-pill"
        title={t("{count} yêu cầu thiếu số liệu", { count: info.missing })}
      >
        {t("Thiếu dữ liệu")}
      </span>
    );
  }
  const value = info[field] || 0;
  if (info.partialMissing) {
    return (
      <span>
        {numberFn(value)}
        <abbr
          className="usage-history-partial-mark"
          title={t("{count} yêu cầu thiếu số liệu", { count: info.missing })}
        >
          *
        </abbr>
      </span>
    );
  }
  return <span>{numberFn(value)}</span>;
}

/** Render request count distinguishing local 0 calls, unsent calls, and missing tokens. */
function RequestsCount({ metrics, t, numberFn, compact = false }) {
  const info = classifyMetrics(metrics);
  if (info.isLocalZero) {
    return (
      <span className="usage-history-local-badge">
        {compact ? t("0 cục bộ") : t("0 (cục bộ)")}
      </span>
    );
  }
  if (info.requests === 0 && info.unsent > 0) {
    return (
      <span className="usage-history-muted">
        0 ({t("{count} chưa gửi", { count: info.unsent })})
      </span>
    );
  }
  return (
    <span>
      {numberFn(info.requests)}
      {info.unsent > 0 ? (
        <span className="usage-history-subnote">
          {" "}
          (+{numberFn(info.unsent)} {t("chưa gửi")})
        </span>
      ) : null}
    </span>
  );
}

function AttemptTokenCell({ attempt, field, t, numberFn }) {
  if (!attempt || attempt.sent === false) {
    return <span className="usage-history-muted">—</span>;
  }
  const value = attempt[field];
  if (field === "reasoning_tokens" || field === "cached_tokens") {
    if (!isFiniteNum(value)) {
      return (
        <span className="usage-history-muted" title={t("Không báo cáo")}>
          —
        </span>
      );
    }
    return <span>{numberFn(value)}</span>;
  }
  if (!isFiniteNum(value)) {
    return <span className="usage-history-missing-pill">{t("Thiếu")}</span>;
  }
  return <span>{numberFn(value)}</span>;
}

function ChevronIcon({ expanded }) {
  return (
    <svg
      className={expanded ? "usage-history-chevron is-expanded" : "usage-history-chevron"}
      viewBox="0 0 16 16"
      width="16"
      height="16"
      aria-hidden="true"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.9"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d="M4.5 6.2 8 9.8l3.5-3.6" />
    </svg>
  );
}

function RunSummaryCard({ run, label, t, numberFn, dateFn, locale }) {
  const statusInfo = formatRunStatus(run.status, t);
  const chips = buildScopeChips(run, t, locale);
  const duration = formatRunDuration(run, numberFn);
  const metrics = classifyMetrics(run);

  return (
    <div className="usage-history-summary-card">
      <div className="usage-history-summary-top">
        {label ? <span className="usage-history-role-tag">{label}</span> : null}
        <strong className="usage-history-book">{formatRunBookTitle(run, t)}</strong>
        <span className={statusInfo.pillClass}>{statusInfo.label}</span>
      </div>
      <div className="usage-history-chips">
        {chips.map((chip) => (
          <span
            key={chip.key}
            className={chip.className || "usage-history-chip"}
            title={chip.title || undefined}
          >
            {chip.text}
          </span>
        ))}
        <span className="usage-history-chip">{formatModeLabel(run, t)}</span>
        {run.phase ? (
          <span className="usage-history-chip">
            {t("Khởi đầu: {phase}", { phase: formatPhaseLabel(run.phase, t) })}
          </span>
        ) : null}
      </div>
      <div className="usage-history-meta-line">
        <span>
          {t("Thời điểm bắt đầu")}: {formatTimestamp(run.started_at, dateFn)}
          {duration ? ` (${duration})` : ""}
        </span>
        {run.model ? (
          <span className="mono-data">
            {run.model}
            {run.reasoning_effort ? ` · ${run.reasoning_effort}` : ""}
            {run.response_mode && ` · ${run.response_mode}`}
            {run.streaming === true && " · SSE"}
          </span>
        ) : null}
      </div>
      {metrics.missing > 0 || metrics.unsent > 0 ? (
        <div className="usage-history-warning-note" role="note">
          {metrics.missing > 0
            ? t("{count} yêu cầu đã gửi thiếu số liệu token — tổng hiển thị chỉ tính phần đã ghi nhận.", {
                count: metrics.missing,
              })
            : null}
          {metrics.missing > 0 && metrics.unsent > 0 ? " " : null}
          {metrics.unsent > 0
            ? t("{count} yêu cầu chưa gửi tới máy chủ AI.", { count: metrics.unsent })
            : null}
        </div>
      ) : null}
    </div>
  );
}

function PhaseMetricsTable({ phases, run, selectedPhase, onSelectPhase, t, numberFn, dateFn }) {
  const totals = classifyMetrics(run);
  return (
    <div className="usage-history-block">
      <div className="usage-history-block-head">
        <h4 className="usage-history-sub-title">{t("Chi tiết theo từng bước")}</h4>
        {totals.partialMissing || totals.allMissing ? (
          <span className="usage-history-legend">
            {t("* Tổng chỉ gồm số token đã ghi nhận")}
          </span>
        ) : null}
      </div>
      <div className="table-wrap">
        <table className="usage-table usage-history-table">
          <thead>
            <tr>
              <th scope="col">{t("Bước")}</th>
              <th scope="col">{t("Trạng thái")}</th>
              <th scope="col">{t("Số lượt")}</th>
              <th scope="col">{t("Token vào")}</th>
              <th scope="col">{t("Token ra")}</th>
              <th scope="col">{t("Suy luận")}</th>
              <th scope="col">{t("Cache")}</th>
              <th scope="col">{t("Tổng")}</th>
              <th scope="col">{t("Thiếu")}</th>
            </tr>
          </thead>
          <tbody>
            {phases.length === 0 ? (
              <tr>
                <td colSpan={9} className="usage-history-empty-cell">
                  {t("Chưa có dữ liệu từng bước cho lần chạy này.")}
                </td>
              </tr>
            ) : (
              phases.map((phase, idx) => {
                const statusInfo = formatRunStatus(phase.status, t);
                const info = classifyMetrics(phase);
                const duration = formatDurationMs(
                  phase.duration_ms,
                  phase.started_at,
                  phase.finished_at,
                  numberFn,
                );
                const isSelected = selectedPhase === phase.phase;
                return (
                  <tr
                    key={`${phase.phase}-${idx}`}
                    className={isSelected ? "is-phase-selected" : undefined}
                  >
                    <td>
                      <button
                        type="button"
                        className="usage-history-phase-link"
                        aria-pressed={isSelected ? "true" : "false"}
                        onClick={() =>
                          onSelectPhase(isSelected ? "all" : phase.phase)
                        }
                      >
                        {formatPhaseLabel(phase.phase, t)}
                      </button>
                      {duration ? (
                        <span className="usage-history-subnote"> · {duration}</span>
                      ) : null}
                    </td>
                    <td>
                      <span className={statusInfo.pillClass}>{statusInfo.label}</span>
                    </td>
                    <td>
                      <RequestsCount metrics={phase} t={t} numberFn={numberFn} />
                    </td>
                    <td>
                      <MetricValue
                        metrics={phase}
                        field="incoming"
                        t={t}
                        numberFn={numberFn}
                      />
                    </td>
                    <td>
                      <MetricValue
                        metrics={phase}
                        field="outgoing"
                        t={t}
                        numberFn={numberFn}
                      />
                    </td>
                    <td>
                      <MetricValue
                        metrics={phase}
                        field="reasoning_tokens"
                        t={t}
                        numberFn={numberFn}
                      />
                    </td>
                    <td>
                      <MetricValue
                        metrics={phase}
                        field="cached_tokens"
                        t={t}
                        numberFn={numberFn}
                      />
                    </td>
                    <td>
                      <MetricValue
                        metrics={phase}
                        field="total"
                        t={t}
                        numberFn={numberFn}
                      />
                    </td>
                    <td>
                      {info.missing > 0 ? (
                        <span className="usage-history-missing-pill">
                          {numberFn(info.missing)}
                        </span>
                      ) : (
                        <span className="usage-history-muted">0</span>
                      )}
                    </td>
                  </tr>
                );
              })
            )}
          </tbody>
          <tfoot>
            <tr className="usage-history-totals-row">
              <th scope="row">{t("Tổng cộng")}</th>
              <td>
                <span className="usage-history-muted">
                  {formatTimestamp(run.finished_at, dateFn)}
                </span>
              </td>
              <td>
                <RequestsCount metrics={run} t={t} numberFn={numberFn} />
              </td>
              <td>
                <MetricValue metrics={run} field="incoming" t={t} numberFn={numberFn} />
              </td>
              <td>
                <MetricValue metrics={run} field="outgoing" t={t} numberFn={numberFn} />
              </td>
              <td>
                <MetricValue
                  metrics={run}
                  field="reasoning_tokens"
                  t={t}
                  numberFn={numberFn}
                />
              </td>
              <td>
                <MetricValue
                  metrics={run}
                  field="cached_tokens"
                  t={t}
                  numberFn={numberFn}
                />
              </td>
              <td>
                <MetricValue metrics={run} field="total" t={t} numberFn={numberFn} />
              </td>
              <td>
                {totals.missing > 0 ? (
                  <span className="usage-history-missing-pill">
                    {numberFn(totals.missing)}
                  </span>
                ) : (
                  <span className="usage-history-muted">0</span>
                )}
              </td>
            </tr>
          </tfoot>
        </table>
      </div>
    </div>
  );
}

function AttemptsByStepSection({
  phases,
  attempts,
  selectedPhase,
  onSelectPhase,
  t,
  numberFn,
  dateFn,
}) {
  const phaseKeys = useMemo(() => {
    const keys = [];
    const seen = new Set();
    for (const p of phases || []) {
      if (p && p.phase && !seen.has(p.phase)) {
        seen.add(p.phase);
        keys.push(p.phase);
      }
    }
    for (const a of attempts || []) {
      if (a && a.phase && !seen.has(a.phase)) {
        seen.add(a.phase);
        keys.push(a.phase);
      }
    }
    return keys;
  }, [phases, attempts]);

  const grouped = useMemo(() => {
    const groups = new Map();
    for (const key of phaseKeys) groups.set(key, []);
    for (const attempt of attempts || []) {
      const key = (attempt && attempt.phase) || "unknown";
      if (!groups.has(key)) groups.set(key, []);
      groups.get(key).push(attempt);
    }
    const entries = [];
    for (const [phase, list] of groups.entries()) {
      if (selectedPhase !== "all" && phase !== selectedPhase) continue;
      if (list.length > 0 || selectedPhase === phase) {
        entries.push({ phase, list });
      }
    }
    return entries;
  }, [phaseKeys, attempts, selectedPhase]);

  return (
    <div className="usage-history-block">
      <div className="usage-history-block-head">
        <h4 className="usage-history-sub-title">{t("Chi tiết từng yêu cầu theo bước")}</h4>
        {phaseKeys.length > 1 ? (
          <div className="usage-history-filter-pills" role="group" aria-label={t("Lọc theo bước")}>
            <button
              type="button"
              className={
                selectedPhase === "all"
                  ? "usage-history-filter-btn is-active"
                  : "usage-history-filter-btn"
              }
              aria-pressed={selectedPhase === "all" ? "true" : "false"}
              onClick={() => onSelectPhase("all")}
            >
              {t("Tất cả")} ({numberFn((attempts || []).length)})
            </button>
            {phaseKeys.map((phaseKey) => {
              const count = (attempts || []).filter((a) => a && a.phase === phaseKey).length;
              return (
                <button
                  key={phaseKey}
                  type="button"
                  className={
                    selectedPhase === phaseKey
                      ? "usage-history-filter-btn is-active"
                      : "usage-history-filter-btn"
                  }
                  aria-pressed={selectedPhase === phaseKey ? "true" : "false"}
                  onClick={() => onSelectPhase(phaseKey)}
                >
                  {formatPhaseLabel(phaseKey, t)} ({numberFn(count)})
                </button>
              );
            })}
          </div>
        ) : null}
      </div>

      {grouped.length === 0 ? (
        <p className="usage-history-empty-copy">
          {selectedPhase !== "all"
            ? t("Bước này không gửi yêu cầu AI nào (chạy cục bộ).")
            : t("Lần chạy này chưa ghi nhận yêu cầu AI nào (0 lượt gửi).")}
        </p>
      ) : (
        <div className="usage-history-step-groups">
          {grouped.map(({ phase, list }) => (
            <div key={phase} className="usage-history-step-group">
              <div className="usage-history-step-group-head">
                <span className="usage-history-step-name">{formatPhaseLabel(phase, t)}</span>
                <span className="field-badge">
                  {list.length === 0
                    ? t("0 (cục bộ)")
                    : t("{count} yêu cầu", { count: list.length })}
                </span>
              </div>
              {list.length === 0 ? (
                <p className="usage-history-empty-copy">
                  {t("Bước này không gửi yêu cầu AI nào (chạy cục bộ).")}
                </p>
              ) : (
                <div className="table-wrap">
                  <table className="usage-table usage-history-attempts-table">
                    <thead>
                      <tr>
                        <th scope="col">{t("Chương / Nhóm")}</th>
                        <th scope="col">{t("Tác vụ")}</th>
                        <th scope="col">{t("Trạng thái")}</th>
                        <th scope="col">{t("Mô hình")}</th>
                        <th scope="col">{t("Thời gian")}</th>
                        <th scope="col">{t("Kích thước")}</th>
                        <th scope="col">{t("Token vào")}</th>
                        <th scope="col">{t("Token ra")}</th>
                        <th scope="col">{t("Suy luận")}</th>
                        <th scope="col">{t("Cache")}</th>
                        <th scope="col">{t("Tổng")}</th>
                        <th scope="col">{t("Thiếu")}</th>
                      </tr>
                    </thead>
                    <tbody>
                      {list.map((attempt, idx) => {
                        const statusInfo = formatAttemptStatus(attempt, t);
                        const failure = requestFailureLabel(attempt, t);
                        const timing = requestTiming(attempt, t, numberFn);
                        const duration = formatDurationMs(
                          attempt.duration_ms,
                          null,
                          null,
                          numberFn,
                        );
                        const sizeInfo = formatSizeSummary(attempt, t, numberFn);
                        const isSentMissing =
                          attempt.sent !== false &&
                          (!isFiniteNum(attempt.incoming) || !isFiniteNum(attempt.outgoing));
                        return (
                          <tr
                            key={`${attempt.job_id || ""}/${attempt.request_id || `${phase}-${idx}`}`}
                            className={isSentMissing ? "is-missing-row" : undefined}
                          >
                            <td>
                              {formatAttemptTarget(attempt, t)}
                              {attempt.job_id ? (
                                <div className="usage-history-subnote mono-data" title={attempt.job_id}>
                                  {t("Lần chạy #{id}", { id: shortJobId(attempt.job_id) })}
                                </div>
                              ) : null}
                              {attempt.request_id && (
                                <details className="usage-history-subnote">
                                  <summary>{t("Mã yêu cầu")}</summary>
                                  <code>{attempt.request_id}</code>
                                  {attempt.connection_attempt && <div>{t("Lần kết nối {n}", { n: attempt.connection_attempt })}</div>}
                                </details>
                              )}
                            </td>
                            <td>
                              <span>{attempt.kind || "—"}</span>
                              {attempt.operation ? (
                                <span className="usage-history-subnote">
                                  {" "}
                                  · {attempt.operation}
                                </span>
                              ) : null}
                            </td>
                            <td>
                              <span className={statusInfo.pillClass}>{statusInfo.label}</span>
                              {failure && <div className="usage-history-subnote">{failure}</div>}
                              {isFiniteNum(attempt.http_status) ? (
                                <span className="usage-history-subnote mono-data">
                                  {" "}
                                  HTTP {attempt.http_status}
                                </span>
                              ) : null}
                            </td>
                            <td className="mono-data">{attempt.model || "—"}</td>
                            <td>
                              <span>{formatTimestamp(attempt.recorded_at, dateFn)}</span>
                              {timing && <div className="usage-history-subnote">{timing}</div>}
                              {duration ? (
                                <span className="usage-history-subnote"> · {duration}</span>
                              ) : null}
                            </td>
                            <td title={sizeInfo.title || undefined}>
                              {sizeInfo.title ? (
                                <details className="usage-history-subnote">
                                  <summary>{sizeInfo.primary}</summary>
                                  {sizeInfo.title.split(" | ").map((line) => <div key={line}>{line}</div>)}
                                </details>
                              ) : sizeInfo.primary}
                              {sizeInfo.secondary ? (
                                <span className="usage-history-subnote mono-data">
                                  {" "}
                                  {sizeInfo.secondary}
                                </span>
                              ) : null}
                            </td>
                            <td>
                              <AttemptTokenCell
                                attempt={attempt}
                                field="incoming"
                                t={t}
                                numberFn={numberFn}
                              />
                            </td>
                            <td>
                              <AttemptTokenCell
                                attempt={attempt}
                                field="outgoing"
                                t={t}
                                numberFn={numberFn}
                              />
                            </td>
                            <td>
                              <AttemptTokenCell
                                attempt={attempt}
                                field="reasoning_tokens"
                                t={t}
                                numberFn={numberFn}
                              />
                            </td>
                            <td>
                              <AttemptTokenCell
                                attempt={attempt}
                                field="cached_tokens"
                                t={t}
                                numberFn={numberFn}
                              />
                            </td>
                            <td>
                              <AttemptTokenCell
                                attempt={attempt}
                                field="total"
                                t={t}
                                numberFn={numberFn}
                              />
                            </td>
                            <td>
                              {attempt.sent === false ? (
                                <span className="usage-history-muted">{t("Chưa gửi")}</span>
                              ) : isSentMissing ? (
                                <span className="usage-history-missing-pill">{t("Thiếu")}</span>
                              ) : (
                                <span className="usage-history-muted">—</span>
                              )}
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

function CompareDeltaCell({ metricsA, metricsB, t, numberFn }) {
  if (!metricsA || !metricsB) return <span className="usage-history-muted">—</span>;
  const a = classifyMetrics(metricsA);
  const b = classifyMetrics(metricsB);
  const pending = (m) => ["running", "interrupted", "skipped"].includes(m.status);
  if (a.missing || b.missing || pending(metricsA) || pending(metricsB)) {
    return <span className="usage-history-muted">—</span>;
  }
  const diff = b.total - a.total;
  const sign = diff > 0 ? "+" : "";
  return (
    <span className={diff > 0 ? "usage-history-diff-up" : diff < 0 ? "usage-history-diff-down" : ""}>
      {sign}{numberFn(diff)}
      {a.total > 0 && <small> ({sign}{numberFn((diff / a.total) * 100, { maximumFractionDigits: 1 })}%)</small>}
    </span>
  );
}

function CompareSideSummary({ metrics, t, numberFn }) {
  if (!metrics) return <td className="usage-history-muted">—</td>;
  const info = classifyMetrics(metrics);
  const metric = (field) => <MetricValue metrics={metrics} field={field} t={t} numberFn={numberFn} />;
  return (
    <td>
      {info.isLocalZero ? <RequestsCount metrics={metrics} t={t} numberFn={numberFn} compact /> : (
        <>
          <strong>{metric("total")}</strong>
          <span className="usage-history-subnote"> · {t("Số lượt")} <RequestsCount metrics={metrics} t={t} numberFn={numberFn} compact /></span>
          <div className="usage-history-subnote">{t("Vào / Ra")} {metric("incoming")} / {metric("outgoing")}</div>
          <div className="usage-history-subnote">{t("Suy luận / Cache")} {metric("reasoning_tokens")} / {metric("cached_tokens")}</div>
        </>
      )}
    </td>
  );
}

function ContributingJobs({ detail, t, numberFn, dateFn, locale }) {
  const session = useSettingsSession();
  const apiRequest = session?.actions?.apiRequest;
  const [jobId, setJobId] = useState("");
  const [entry, setEntry] = useState({ status: "idle", data: null, error: "" });
  const [retry, setRetry] = useState(0);
  const [selectedPhase, setSelectedPhase] = useState("all");
  const selectorId = React.useId();
  const jobs = detail.jobs || [];

  useEffect(() => {
    if (!jobId || !apiRequest) return undefined;
    let active = true;
    const ctrl = new AbortController();
    setEntry({ status: "loading", data: null, error: "" });
    apiRequest(`/api/usage/runs/${encodeURIComponent(jobId)}`, { signal: ctrl.signal })
      .then((data) => {
        if (active) setEntry({ status: "ready", data, error: "" });
      })
      .catch((err) => {
        if (active && err?.name !== "AbortError") {
          setEntry({ status: "error", data: null, error: err?.message || t("Không thể tải chi tiết lần chạy.") });
        }
      });
    return () => { active = false; ctrl.abort(); };
  }, [apiRequest, jobId, retry, t]);

  if (!jobs.length) return null;
  return (
    <details className="usage-history-contributing-jobs">
      <summary>{t("{count} lần thực thi", { count: jobs.length })}</summary>
      <div className="usage-history-job-inspector">
        <p className="usage-history-empty-copy">
          {jobs.every((job) => !job.production_id)
            ? t("Lịch sử chưa phân nhóm")
            : t("Các lần chạy được xếp từ cũ đến mới. Tổng token bao gồm cả các lần tiếp tục và thử lại.")}
        </p>
        <label className="field-label" htmlFor={selectorId}>{t("Xem chi tiết lần thực thi")}</label>
        <select
          id={selectorId}
          className="ui-locale-select usage-history-job-select"
          form=""
          value={jobId}
          onChange={(event) => {
            setJobId(event.target.value);
            setEntry({ status: "idle", data: null, error: "" });
            setSelectedPhase("all");
          }}
        >
          <option value="">{t("Chọn lần chạy để xem các bước và yêu cầu")}</option>
          {jobs.map((job) => (
            <option key={job.job_id} value={job.job_id}>{formatRunSelectorOption(job, t, dateFn, locale)}</option>
          ))}
        </select>
        {jobId && entry.status === "loading" ? (
          <p className="usage-history-empty-copy" role="status">{t("Đang tải chi tiết lần chạy…")}</p>
        ) : null}
        {entry.status === "error" ? (
          <div className="inline-feedback tone-error usage-history-feedback" role="alert">
            <span>{entry.error}</span>
            <button type="button" className="usage-history-link-btn" onClick={() => setRetry((value) => value + 1)}>{t("Thử lại")}</button>
          </div>
        ) : null}
        {jobId && entry.data ? (
          <>
            <RunSummaryCard run={entry.data.run} t={t} numberFn={numberFn} dateFn={dateFn} locale={locale} />
            <PhaseMetricsTable phases={entry.data.phases || []} run={entry.data.run} selectedPhase={selectedPhase} onSelectPhase={setSelectedPhase} t={t} numberFn={numberFn} dateFn={dateFn} />
            <AttemptsByStepSection phases={entry.data.phases || []} attempts={entry.data.attempts || []} selectedPhase={selectedPhase} onSelectPhase={setSelectedPhase} t={t} numberFn={numberFn} dateFn={dateFn} />
          </>
        ) : null}
      </div>
    </details>
  );
}

function RunCompareView({
  detailA,
  detailB,
  onClearCompare,
  t,
  numberFn,
  dateFn,
  locale,
}) {
  const [inspectSide, setInspectSide] = useState("a");
  const [selectedPhase, setSelectedPhase] = useState("all");
  const rows = useMemo(() => buildComparePhaseRows(detailA, detailB), [detailA, detailB]);
  const runA = detailA.run;
  const runB = detailB.run;
  const activeDetail = inspectSide === "b" ? detailB : detailA;
  const productionView = isFiniteNum(runA.job_count);
  const labelA = t(productionView ? "Lần sản xuất A" : "Lần chạy A");
  const labelB = t(productionView ? "Lần sản xuất B" : "Lần chạy B");

  return (
    <div id="usage-history-compare-view" className="usage-history-compare-view">
      <div className="usage-history-block-head">
        <h4 className="usage-history-sub-title">{t(productionView ? "Đối chiếu hai lần sản xuất theo từng bước" : "Đối chiếu hai lần chạy theo từng bước")}</h4>
        <button
          id="usage-history-clear-compare-btn"
          type="button"
          className="usage-history-link-btn"
          onClick={onClearCompare}
        >
          {t("Bỏ đối chiếu")}
        </button>
      </div>

      <div className="usage-history-compare-cards">
        <RunSummaryCard
          run={runA}
          label={labelA}
          t={t}
          numberFn={numberFn}
          dateFn={dateFn}
          locale={locale}
        />
        <RunSummaryCard
          run={runB}
          label={labelB}
          t={t}
          numberFn={numberFn}
          dateFn={dateFn}
          locale={locale}
        />
      </div>

      <div className="table-wrap">
        <table className="usage-table usage-history-compare-table">
          <thead>
            <tr>
              <th scope="col">{t("Bước")}</th>
              <th scope="col">{labelA}</th>
              <th scope="col">{labelB}</th>
              <th scope="col">{t("Chênh lệch")} (B − A)</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((row) => (
              <tr key={row.phase}>
                <td>{formatPhaseLabel(row.phase, t)}</td>
                <CompareSideSummary metrics={row.a} t={t} numberFn={numberFn} />
                <CompareSideSummary metrics={row.b} t={t} numberFn={numberFn} />
                <td>
                  <CompareDeltaCell metricsA={row.a} metricsB={row.b} t={t} numberFn={numberFn} />
                </td>
              </tr>
            ))}
          </tbody>
          <tfoot>
            <tr className="usage-history-totals-row">
              <th scope="row">{t("Tổng cộng")}</th>
              <CompareSideSummary metrics={runA} t={t} numberFn={numberFn} />
              <CompareSideSummary metrics={runB} t={t} numberFn={numberFn} />
              <td>
                <CompareDeltaCell metricsA={runA} metricsB={runB} t={t} numberFn={numberFn} />
              </td>
            </tr>
          </tfoot>
        </table>
      </div>

      <div className="usage-history-inspect-switch">
        <span className="field-label">{t("Xem chi tiết yêu cầu của")}:</span>
        <div className="usage-history-filter-pills" role="group">
          <button
            type="button"
            className={
              inspectSide === "a" ? "usage-history-filter-btn is-active" : "usage-history-filter-btn"
            }
            aria-pressed={inspectSide === "a" ? "true" : "false"}
            onClick={() => {
              setInspectSide("a");
              setSelectedPhase("all");
            }}
          >
            {labelA} (#{shortJobId(runA.job_id)})
          </button>
          <button
            type="button"
            className={
              inspectSide === "b" ? "usage-history-filter-btn is-active" : "usage-history-filter-btn"
            }
            aria-pressed={inspectSide === "b" ? "true" : "false"}
            onClick={() => {
              setInspectSide("b");
              setSelectedPhase("all");
            }}
          >
            {labelB} (#{shortJobId(runB.job_id)})
          </button>
        </div>
      </div>

      <ContributingJobs key={activeDetail.run.job_id} detail={activeDetail} t={t} numberFn={numberFn} dateFn={dateFn} locale={locale} />
      <AttemptsByStepSection
        phases={activeDetail.phases || []}
        attempts={activeDetail.attempts || []}
        selectedPhase={selectedPhase}
        onSelectPhase={setSelectedPhase}
        t={t}
        numberFn={numberFn}
        dateFn={dateFn}
      />
    </div>
  );
}

/**
 * Accessible, responsive, compact per-run token usage history and comparison
 * section mounted inside Settings Overview. Fetches lazily on expand using
 * `session.actions.apiRequest` while leaving existing aggregate totals intact.
 */
export function SettingsUsageHistory() {
  const { t } = useI18n();
  const session = useSettingsSession();
  const [expanded, setExpanded] = useState(false);
  const [view, setView] = useState("productions");
  return (
    <section id="usage-history-section" className="usage-history-section" aria-labelledby="usage-history-toggle">
      <button id="usage-history-toggle" type="button" className="usage-history-toggle" aria-expanded={expanded ? "true" : "false"} aria-controls="usage-history-body" onClick={() => session && setExpanded((value) => !value)}>
        <span className="usage-history-toggle-text" data-i18n="">{t("Lịch sử từng lần chạy")}</span>
        <ChevronIcon expanded={expanded} />
      </button>
      <div id="usage-history-body" className="usage-history-body" hidden={!expanded || !session}>
        {expanded && session ? (
          <UsageHistoryContent key={view} view={view} onChangeView={setView} />
        ) : null}
      </div>
    </section>
  );
}

function UsageHistoryContent({ view, onChangeView }) {
  const { t, number: numberFn, date: dateFn, locale } = useI18n();
  const session = useSettingsSession();
  const productionView = view === "productions";
  const [offset, setOffset] = useState(0);
  const [listState, setListState] = useState({
    status: "idle",
    runs: [],
    total: 0,
    unassigned: 0,
    error: "",
  });
  const [selectedJobId, setSelectedJobId] = useState("");
  const [compareJobId, setCompareJobId] = useState("");
  const [selectedPhase, setSelectedPhase] = useState("all");
  const [detailsById, setDetailsById] = useState({});

  const cacheEpochRef = useRef(0);
  const listReqSeqRef = useRef(0);
  const listAbortRef = useRef(null);
  const detailAbortsRef = useRef(new Map());
  const selectedJobRef = useRef("");
  selectedJobRef.current = selectedJobId;
  const compareJobRef = useRef("");
  compareJobRef.current = compareJobId;

  const apiRequest =
    session && session.actions && typeof session.actions.apiRequest === "function"
      ? session.actions.apiRequest
      : null;

  const abortAllRequests = useCallback(() => {
    if (listAbortRef.current) {
      try {
        listAbortRef.current.abort();
      } catch (_err) {
        // Ignore abort errors.
      }
      listAbortRef.current = null;
    }
    for (const ctrl of detailAbortsRef.current.values()) {
      try {
        ctrl.abort();
      } catch (_err) {
        // Ignore abort errors.
      }
    }
    detailAbortsRef.current.clear();
  }, []);

  useEffect(() => abortAllRequests, [abortAllRequests]);

  const fetchRunDetail = useCallback(
    async (jobId, { force = false } = {}) => {
      if (!apiRequest || !jobId) return;
      const existingAbort = detailAbortsRef.current.get(jobId);
      if (existingAbort && !force) return;
      if (existingAbort) {
        try {
          existingAbort.abort();
        } catch (_err) {
          // Ignore abort errors.
        }
      }
      const epoch = cacheEpochRef.current;
      const ctrl = typeof AbortController === "function" ? new AbortController() : null;
      if (ctrl) detailAbortsRef.current.set(jobId, ctrl);
      setDetailsById((prev) => {
        if (!force && prev[jobId] && prev[jobId].status === "ready") return prev;
        return {
          ...prev,
          [jobId]: { status: "loading", data: prev[jobId] ? prev[jobId].data : null, error: "" },
        };
      });
      try {
        const data = await apiRequest(
          `/api/usage/${view}/${encodeURIComponent(jobId)}`,
          ctrl ? { signal: ctrl.signal } : {},
        );
        if (detailAbortsRef.current.get(jobId) === ctrl) {
          detailAbortsRef.current.delete(jobId);
        }
        if (epoch !== cacheEpochRef.current) return;
        setDetailsById((prev) => ({
          ...prev,
          [jobId]: { status: "ready", data, error: "" },
        }));
      } catch (err) {
        if (detailAbortsRef.current.get(jobId) === ctrl) {
          detailAbortsRef.current.delete(jobId);
        }
        if (err && err.name === "AbortError") return;
        if (epoch !== cacheEpochRef.current) return;
        setDetailsById((prev) => ({
          ...prev,
          [jobId]: {
            status: "error",
            data: null,
            error: (err && err.message) || t("Không thể tải chi tiết lần chạy."),
          },
        }));
      }
    },
    [apiRequest, t, view],
  );

  const fetchRunsPage = useCallback(
    async (nextOffset, { resetCache = false } = {}) => {
      if (!apiRequest) return;
      if (listAbortRef.current) {
        try {
          listAbortRef.current.abort();
        } catch (_err) {
          // Ignore abort errors.
        }
      }
      if (resetCache) {
        cacheEpochRef.current += 1;
        for (const ctrl of detailAbortsRef.current.values()) {
          try {
            ctrl.abort();
          } catch (_err) {
            // Ignore abort errors.
          }
        }
        detailAbortsRef.current.clear();
        setDetailsById({});
      }

      const seq = ++listReqSeqRef.current;
      const ctrl = typeof AbortController === "function" ? new AbortController() : null;
      listAbortRef.current = ctrl;
      setOffset(nextOffset);
      setListState((prev) => ({
        ...prev,
        status: "loading",
        error: "",
      }));

      try {
        const payload = await apiRequest(
          `/api/usage/${view}?offset=${nextOffset}&limit=${PAGE_LIMIT}`,
          ctrl ? { signal: ctrl.signal } : {},
        );
        if (seq !== listReqSeqRef.current) return;
        const runs = Array.isArray(payload && payload.runs) ? payload.runs : [];
        const total = Number((payload && payload.total) || 0);
        const unassigned = Number((payload && payload.unassigned) || 0);
        setListState({
          status: "ready",
          runs,
          total,
          unassigned,
          error: "",
        });

        let nextPrimary = selectedJobRef.current;
        if (!nextPrimary) {
          nextPrimary = runs[0] ? runs[0].job_id : "";
          setSelectedJobId(nextPrimary);
          setSelectedPhase("all");
        }
        if (nextPrimary) {
          fetchRunDetail(nextPrimary, { force: resetCache });
        }
        const activeCompare = compareJobRef.current;
        if (activeCompare && activeCompare !== nextPrimary) {
          fetchRunDetail(activeCompare, { force: resetCache });
        }
      } catch (err) {
        if (err && err.name === "AbortError") return;
        if (seq !== listReqSeqRef.current) return;
        setListState((prev) => ({
          ...prev,
          status: "error",
          error: (err && err.message) || t("Không thể tải lịch sử lần chạy."),
        }));
      }
    },
    [apiRequest, fetchRunDetail, t, view],
  );

  useEffect(() => { fetchRunsPage(0); }, [fetchRunsPage]);

  const handleSelectPrimary = (jobId) => {
    setSelectedJobId(jobId);
    setSelectedPhase("all");
    if (compareJobId === jobId) {
      setCompareJobId("");
    }
    if (jobId && (!detailsById[jobId] || detailsById[jobId].status === "error")) {
      fetchRunDetail(jobId);
    }
  };

  const handleSelectCompare = (jobId) => {
    if (!jobId || jobId === selectedJobId) {
      setCompareJobId("");
      return;
    }
    setCompareJobId(jobId);
    if (!detailsById[jobId] || detailsById[jobId].status === "error") {
      fetchRunDetail(jobId);
    }
  };

  const runs = listState.runs;
  const total = listState.total;
  const unassigned = listState.unassigned;
  const rangeStart = runs.length > 0 ? offset + 1 : 0;
  const rangeEnd = offset + runs.length;
  const hasPrev = offset > 0;
  const hasNext = offset + runs.length < total;
  const primaryEntry = selectedJobId ? detailsById[selectedJobId] : null;
  const compareEntry = compareJobId ? detailsById[compareJobId] : null;

  // Keep options consistent even when selected/compared runs are on a different page.
  const compareOptions = useMemo(() => {
    const out = [...runs];
    if (compareJobId && !out.some((r) => r.job_id === compareJobId) && compareEntry && compareEntry.data && compareEntry.data.run) {
      out.unshift(compareEntry.data.run);
    }
    return out;
  }, [runs, compareJobId, compareEntry]);

  return (
    <>
      <div className="usage-history-view-switch usage-history-filter-pills" role="group" aria-label={t("Xem lịch sử theo")}>
        <button id="usage-history-productions-btn" type="button" className={`usage-history-filter-btn${productionView ? " is-active" : ""}`} aria-pressed={productionView} onClick={() => onChangeView("productions")}>{t("Lần sản xuất")}</button>
        <button id="usage-history-jobs-btn" type="button" className={`usage-history-filter-btn${!productionView ? " is-active" : ""}`} aria-pressed={!productionView} onClick={() => onChangeView("runs")}>{t("Từng lần chạy")}</button>
      </div>
      <p className="usage-history-empty-copy">
        {t(productionView
          ? "Gộp khởi chạy, tiếp tục và thử lại trong cùng lần sản xuất. Chạy lại tạo lần sản xuất mới."
          : "Xem riêng từng lần chạy, kể cả lượt thử kết nối AI.")}
      </p>
      <div className="usage-history-toolbar">
        <div className="usage-history-toolbar-meta">
          <span className="usage-history-total-label">
            {t(productionView ? "Tổng {count} lần sản xuất" : "Tổng {count} lần chạy", { count: total })}
          </span>
          {unassigned > 0 ? (
            <span className="usage-history-subnote">
              {" "}
              · {t("{count} lượt cũ trước khi theo dõi theo lần chạy", { count: unassigned })}
            </span>
          ) : null}
        </div>
        <div className="usage-history-toolbar-actions">
          {total > PAGE_LIMIT || offset > 0 ? (
            <div className="usage-history-pagination" role="group" aria-label={t("Phân trang lịch sử lần chạy")}>
              <button
                id="usage-history-prev-btn"
                type="button"
                className="usage-history-page-btn"
                disabled={!hasPrev || listState.status === "loading"}
                onClick={() => fetchRunsPage(Math.max(0, offset - PAGE_LIMIT))}
              >
                {t("Trang trước")}
              </button>
              <span className="usage-history-page-range mono-data">
                {numberFn(rangeStart)}–{numberFn(rangeEnd)} / {numberFn(total)}
              </span>
              <button
                id="usage-history-next-btn"
                type="button"
                className="usage-history-page-btn"
                disabled={!hasNext || listState.status === "loading"}
                onClick={() => fetchRunsPage(offset + PAGE_LIMIT)}
              >
                {t("Trang sau")}
              </button>
            </div>
          ) : null}
          <sakuga-studio-button
            variant="secondary"
            size="sm"
            sfx="none"
            disabled={listState.status === "loading" || undefined}
          >
            <button
              id="usage-history-refresh-btn"
              type="button"
              disabled={listState.status === "loading"}
              onClick={() => fetchRunsPage(offset, { resetCache: true })}
            >
              {t("Làm mới")}
            </button>
          </sakuga-studio-button>
        </div>
      </div>

      {listState.status === "error" ? (
        <div className="inline-feedback tone-error usage-history-feedback" role="alert">
          <span>{listState.error}</span>
          <button
            type="button"
            className="usage-history-link-btn"
            onClick={() => fetchRunsPage(offset, { resetCache: true })}
          >
            {t("Thử lại")}
          </button>
        </div>
      ) : null}

      {listState.status === "loading" && runs.length === 0 ? (
        <p className="usage-history-empty-copy" role="status" aria-live="polite">
          {t("Đang tải lịch sử lần chạy…")}
        </p>
      ) : null}

      {listState.status === "ready" && runs.length === 0 ? (
        <p className="usage-history-empty-copy">
          {t(productionView ? "Chưa có lần sản xuất nào được ghi nhận." : "Chưa có lần chạy nào được ghi nhận.")}
        </p>
      ) : null}

      {runs.length > 0 ? (
        <>
          <div className="usage-history-runs-list" role="list" aria-label={t(productionView ? "Danh sách lần sản xuất gần đây" : "Danh sách lần chạy gần đây")}>
            {runs.map((run) => {
              const isPrimary = run.job_id === selectedJobId;
              const isCompared = run.job_id === compareJobId;
              const statusInfo = formatRunStatus(run.status, t);
              const chips = buildScopeChips(run, t, locale);
              const metrics = classifyMetrics(run);
              const duration = formatRunDuration(run, numberFn);
              return (
                <div
                  key={run.job_id}
                  role="listitem"
                  className={`usage-history-run-item${isPrimary ? " is-primary" : ""}${isCompared ? " is-compared" : ""}`}
                >
                  <button
                    type="button"
                    className="usage-history-run-select"
                    aria-pressed={isPrimary ? "true" : "false"}
                    onClick={() => handleSelectPrimary(run.job_id)}
                  >
                    <div className="usage-history-run-row-top">
                      <span className="usage-history-book">{formatRunBookTitle(run, t)}</span>
                      <span className={statusInfo.pillClass}>{statusInfo.label}</span>
                    </div>
                    <div className="usage-history-chips">
                      {chips.map((chip) => (
                        <span
                          key={chip.key}
                          className={chip.className || "usage-history-chip"}
                          title={chip.title || undefined}
                        >
                          {chip.text}
                        </span>
                      ))}
                      <span className="usage-history-chip">{formatModeLabel(run, t)}</span>
                      {run.phase ? (
                        <span className="usage-history-chip">
                          {formatPhaseLabel(run.phase, t)}
                        </span>
                      ) : null}
                    </div>
                    <div className="usage-history-run-row-bottom">
                      <span>
                        {formatTimestamp(run.started_at, dateFn)}
                        {duration ? ` (${duration})` : ""}
                      </span>
                      {run.model ? <span className="mono-data">{run.model}</span> : null}
                      <span className="usage-history-run-metrics">
                        <RequestsCount metrics={run} t={t} numberFn={numberFn} compact />
                        {" · "}
                        {metrics.isLocalZero ? (
                          <span className="usage-history-muted">{t("Không gọi AI")}</span>
                        ) : metrics.allMissing ? (
                          <span className="usage-history-missing-pill">{t("Thiếu dữ liệu")}</span>
                        ) : (
                          <span>
                            {t("Tổng: {value}", { value: numberFn(metrics.total) })}
                            {metrics.partialMissing ? "*" : ""}
                          </span>
                        )}
                      </span>
                    </div>
                  </button>
                  <div className="usage-history-run-compare-col">
                    <button
                      type="button"
                      className={
                        isCompared
                          ? "usage-history-compare-btn is-active"
                          : "usage-history-compare-btn"
                      }
                      aria-pressed={isCompared ? "true" : "false"}
                      disabled={isPrimary}
                      onClick={() =>
                        handleSelectCompare(isCompared ? "" : run.job_id)
                      }
                    >
                      {isCompared ? t("Đang đối chiếu") : t("Đối chiếu")}
                    </button>
                  </div>
                </div>
              );
            })}
          </div>

          <div className="usage-history-compare-bar">
            <label className="field-label" htmlFor="usage-history-compare-select">
              {t(productionView ? "Đối chiếu với lần sản xuất" : "Đối chiếu với lần chạy")}
            </label>
            <select
              id="usage-history-compare-select"
              className="ui-locale-select usage-history-compare-select"
              form=""
              value={compareJobId}
              onChange={(event) => handleSelectCompare(event.target.value)}
            >
              <option value="">{t("Không đối chiếu")}</option>
              {compareOptions.map((run) => (
                <option
                  key={run.job_id}
                  value={run.job_id}
                  disabled={run.job_id === selectedJobId}
                >
                  {formatRunSelectorOption(run, t, dateFn, locale)}
                </option>
              ))}
            </select>
          </div>

          {selectedJobId && primaryEntry && primaryEntry.status === "loading" && !primaryEntry.data ? (
            <p className="usage-history-empty-copy" role="status" aria-live="polite">
              {t("Đang tải chi tiết lần chạy…")}
            </p>
          ) : null}

          {selectedJobId && primaryEntry && primaryEntry.status === "error" ? (
            <div className="inline-feedback tone-error usage-history-feedback" role="alert">
              <span>{primaryEntry.error}</span>
              <button
                type="button"
                className="usage-history-link-btn"
                onClick={() => fetchRunDetail(selectedJobId, { force: true })}
              >
                {t("Thử lại")}
              </button>
            </div>
          ) : null}

          {compareJobId && compareEntry && compareEntry.status === "loading" && !compareEntry.data ? (
            <p className="usage-history-empty-copy" role="status" aria-live="polite">
              {t("Đang tải dữ liệu đối chiếu…")}
            </p>
          ) : null}

          {compareJobId && compareEntry && compareEntry.status === "error" ? (
            <div className="inline-feedback tone-error usage-history-feedback" role="alert">
              <span>{compareEntry.error}</span>
              <button
                type="button"
                className="usage-history-link-btn"
                onClick={() => fetchRunDetail(compareJobId, { force: true })}
              >
                {t("Thử lại")}
              </button>
            </div>
          ) : null}

          {primaryEntry && primaryEntry.data && compareEntry && compareEntry.data ? (
            <RunCompareView
              key={selectedJobId + "/" + compareJobId}
              detailA={primaryEntry.data}
              detailB={compareEntry.data}
              onClearCompare={() => setCompareJobId("")}
              t={t}
              numberFn={numberFn}
              dateFn={dateFn}
              locale={locale}
            />
          ) : primaryEntry && primaryEntry.data ? (
            <div id="usage-history-detail-view" className="usage-history-detail-view">
              <RunSummaryCard
                run={primaryEntry.data.run}
                label=""
                t={t}
                numberFn={numberFn}
                dateFn={dateFn}
                locale={locale}
              />
              <ContributingJobs key={selectedJobId} detail={primaryEntry.data} t={t} numberFn={numberFn} dateFn={dateFn} locale={locale} />
              <PhaseMetricsTable
                phases={primaryEntry.data.phases || []}
                run={primaryEntry.data.run}
                selectedPhase={selectedPhase}
                onSelectPhase={setSelectedPhase}
                t={t}
                numberFn={numberFn}
                dateFn={dateFn}
              />
              <AttemptsByStepSection
                phases={primaryEntry.data.phases || []}
                attempts={primaryEntry.data.attempts || []}
                selectedPhase={selectedPhase}
                onSelectPhase={setSelectedPhase}
                t={t}
                numberFn={numberFn}
                dateFn={dateFn}
              />
            </div>
          ) : null}
        </>
      ) : null}
    </>
  );
}
