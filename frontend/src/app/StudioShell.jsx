import React, { useRef } from "react";
import { StudioGlobalChrome } from "../features/studio/components/MobileTopbar.jsx";
import { ProjectRail } from "../features/studio/components/ProjectRail.jsx";
import { ChapterPane } from "../features/studio/components/ChapterPane.jsx";
import { ReaderWorkspace } from "../features/studio/components/ReaderWorkspace.jsx";
import { OutputPane } from "../features/studio/components/OutputPane.jsx";
import { SettingsPage } from "../features/settings/components/SettingsPage.jsx";
import {
  CreateProjectDialog,
  ProjectContextMenu,
  ProjectDeleteDialog,
  ProjectRenameDialog,
} from "../features/studio/components/ProjectDialogs.jsx";
import { ProjectImportDialog } from "../features/studio/components/ProjectImportDialog.jsx";
import {
  ConsentDialog,
  SingleVoiceDialog,
  UncertainRetryDialog,
  VoiceAssignmentDialog,
} from "../features/studio/components/WorkflowDialogs.jsx";
import { M4bExportDialog } from "../features/studio/components/M4bExportDialog.jsx";
import { OmniAddVoiceDialog, OmniDeleteVoiceDialog } from "../features/voices/components/OmniVoiceDialogs.jsx";
import { useSettingsPresentation } from "../features/settings/presentation/hooks.js";
import { useInertSync, useWorkspaceSlice } from "../features/studio/presentation/index.js";
import { useI18n, useLocalizedRootRef } from "../i18n/index.jsx";

function LibraryDrawerShell({ children }) {
  const { t } = useI18n();
  const drawers = useWorkspaceSlice("drawers");
  const drawerRef = useRef(null);
  const localizedDrawerRef = useLocalizedRootRef(drawerRef);
  useInertSync(drawerRef, drawers.libraryInert);

  return (
    <div
      id="library-drawer"
      ref={localizedDrawerRef}
      className={drawers.libraryOpen ? "library-drawer is-drawer-open" : "library-drawer"}
      role={drawers.libraryOpen ? "dialog" : undefined}
      aria-modal={drawers.libraryOpen ? "true" : undefined}
      tabIndex={drawers.libraryOpen ? -1 : undefined}
      aria-hidden={drawers.libraryInert ? "true" : undefined}
      aria-label={t("Thư viện và danh sách chương")}
      data-i18n-attrs="aria-label"
    >
      {children}
    </div>
  );
}

/**
 * Root React 19 Studio Shell — single source of truth for both build-time SSR
 * (src/story_audiobook/web/static/index.html) and browser production hydration.
 */
export function StudioShell() {
  const settingsOpen = useSettingsPresentation((snapshot) => snapshot.page.visible);
  return (
    <>
      <StudioGlobalChrome />

      <div id="studio" className="studio-shell" hidden={settingsOpen}>
        <LibraryDrawerShell>
          <ProjectRail />
          <ChapterPane />
        </LibraryDrawerShell>

        <ReaderWorkspace />
        <OutputPane />
      </div>

      <ProjectContextMenu />
      <ProjectRenameDialog />
      <ProjectDeleteDialog />
      <CreateProjectDialog />
      <ProjectImportDialog />
      <VoiceAssignmentDialog />
      <M4bExportDialog />
      <ConsentDialog />
      <UncertainRetryDialog />

      <SettingsPage />

      <OmniAddVoiceDialog />
      <OmniDeleteVoiceDialog />
      <SingleVoiceDialog />
    </>
  );
}
