import React from "react";
import { SettingsReadinessList, SettingsUsageRows } from "./SettingsOverview.jsx";
import { SettingsUsageHistory } from "./SettingsUsageHistory.jsx";
import { useSettingsPresentation, useSettingsSession } from "../presentation/index.js";
import { useI18n } from "../../../i18n/index.jsx";

const USAGE_TABLE_HEADERS = ["Loại tác vụ", "Số lượt", "Token vào", "Token ra", "Tổng"];

export function SettingsOverviewPanel() {
  const { t } = useI18n();
  const session = useSettingsSession();
  const page = useSettingsPresentation((snap) => snap.page);
  const overview = useSettingsPresentation((snap) => snap.overview);

  const hasSession = Boolean(session);
  const panelHidden = hasSession ? page.tab !== "overview" : true;

  return (
    <section
      id="settings-panel-overview"
      className="settings-panel"
      role="tabpanel"
      data-panel="overview"
      aria-labelledby="settings-tab-overview"
      hidden={panelHidden}
    >
      <p id="setup-summary" className="modal-copy">
        {hasSession ? overview.summary : ""}
      </p>
      <ul id="setup-components" className="readiness-list">
        {hasSession && overview.components.length > 0 ? (
          <SettingsReadinessList components={overview.components} />
        ) : null}
      </ul>
      <p id="setup-note" className="modal-note">
        {hasSession ? overview.note : ""}
      </p>

      <div className="usage-section">
        <h3 className="sub-heading" data-i18n="">
          {t("Token AI đã ghi nhận")}
        </h3>
        <div id="usage-totals" className="usage-totals">
          {hasSession ? overview.usageTotalsText : ""}
        </div>
        <div
          id="usage-rows-wrap"
          className="table-wrap usage-table-wrap"
          hidden={!hasSession || overview.usageRowsHidden}
        >
          <table className="usage-table">
            <thead>
              <tr>
                {USAGE_TABLE_HEADERS.map((heading) => (
                  <th key={heading} scope="col" data-i18n="">
                    {t(heading)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody id="usage-rows-tbody">
              {hasSession && overview.usageRows.length > 0 ? (
                <SettingsUsageRows rows={overview.usageRows} />
              ) : null}
            </tbody>
          </table>
        </div>
      </div>

      <SettingsUsageHistory />
    </section>
  );
}
