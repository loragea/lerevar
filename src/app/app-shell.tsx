import { LerevarTitlebarLayout } from "@/components/custom/lerevar-titlebar";
import { CoAdminUploadProvider } from "@/features/co-admin/context/upload-context";
import { useConfig } from "@/features/config/context/config-context-provider";
import { CloseQuestion } from "@/features/instances/components/stop-server-dialog";
import { BackgroundOperationProvider } from "@/features/instances/context/background-operation-context";
import { ProcessStatusProvider } from "@/features/instances/context/process-status-context";
import { useCallback, type ReactNode } from "react";

export function AppShell({ children }: { children: ReactNode }) {
  const config = useConfig();

  const resolveInstanceName = useCallback(
    (instanceId: string | null) => {
      if (!instanceId || !config) return null;
      return (
        config.ownedInstances?.find((instance) => instance.id === instanceId)
          ?.name ??
        config.syncedInstances?.find((instance) => instance.id === instanceId)
          ?.name ??
        instanceId
      );
    },
    [config],
  );

  return (
    <BackgroundOperationProvider>
      <ProcessStatusProvider resolveInstanceName={resolveInstanceName}>
        <CloseQuestion />
        <CoAdminUploadProvider>
          <LerevarTitlebarLayout>{children}</LerevarTitlebarLayout>
        </CoAdminUploadProvider>
      </ProcessStatusProvider>
    </BackgroundOperationProvider>
  );
}
