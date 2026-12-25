import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Separator } from "@/components/ui/separator";
import { InstanceCoAdminLink } from "@/features/co-admin/components/co-admin-links";
import { ChooseRuntimeSection } from "@/features/instances/components/choose-runtime-section";
import { GameFilesNotice } from "@/features/instances/components/game-files-notice";
import { SyncProgressPanel } from "@/features/instances/components/sync-progress-panel";
import { InstanceEditSection } from "@/features/instances/components/instance-edit-section";
import { DownloadPageSection } from "@/features/instances/components/download-page-section";
import { RuntimeHintSection } from "@/features/instances/components/runtime-hint-section";
import { RuntimeHealthNotice } from "@/features/instances/components/runtime-health-notice";
import { RuntimeMismatchNotice } from "@/features/instances/components/runtime-mismatch-notice";
import { DeleteInstanceSection } from "@/features/instances/components/delete-instance-section";
import { useConfig } from "@/features/config/context/config-context-provider";
import { useBackgroundOperation } from "@/features/instances/context/background-operation-context";
import { useInstanceProcess } from "@/features/instances/hooks/use-instance-process";
import { useInstanceSync } from "@/features/instances/hooks/use-instance-sync";
import { formatSyncAddress } from "@/features/instances/schemas/host-address-schema";
import { isWindowsPlatform } from "@/lib/platform";
import { cn } from "@/lib/utils";
import type { RuntimeMismatch } from "@/types";
import { InstanceConfig } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import {
  ArrowLeft,
  FolderOpen,
  Network,
  Play,
  RefreshCw,
  Server,
  Settings2,
  ServerCog,
  Square,
} from "lucide-react";
import type { ReactNode } from "react";
import { toast } from "sonner";
import { Link, useParams } from "wouter";

const detailCardClass =
  "gap-0 border-border/80 bg-card/70 py-0 shadow-[0_0_15px_hsl(var(--accent)/0.08)] ring-1 ring-accent/20";

async function activateLerevarSync(instanceId: string) {
  try {
    await invoke("activate_hosting_instance", { instanceId });
    toast.success("Hosting active — serving your last saved manifest");
  } catch (error) {
    toast.error(String(error));
  }
}

export function InstanceDetailPage() {
  const params = useParams<{ id: string }>();
  const id = params.id ?? "unknown";

  const config = useConfig();
  const ownedInstance = config?.ownedInstances?.find(
    (instance) => instance.id === id,
  );
  const syncedInstance = config?.syncedInstances?.find(
    (instance) => instance.id === id,
  );

  const instance = ownedInstance ?? syncedInstance;
  const type: "owned" | "synced" = ownedInstance ? "owned" : "synced";

  if (!instance) {
    return (
      <div className="mx-auto flex w-full max-w-lg flex-col items-center gap-6 py-12 text-center">
        <p className="font-display text-sm tracking-[0.15em] text-accent uppercase">
          Instance not found
        </p>
        <Button variant="outline" asChild>
          <Link href="/">Back to dashboard</Link>
        </Button>
      </div>
    );
  }

  // Keyed, since going from one instance straight to another keeps this page:
  // what was typed or found out about the first must not carry over.
  if (type === "owned") {
    return <OwnedInstanceDetail key={instance.id} instance={instance} />;
  }

  return <SyncedInstanceDetail key={instance.id} instance={instance} />;
}

function InstanceDetailShell({
  backHref,
  backLabel,
  kindLabel,
  instance,
  footer,
  children,
}: {
  backHref: string;
  backLabel: string;
  kindLabel: string;
  instance: InstanceConfig;
  footer?: ReactNode;
  children: ReactNode;
}) {
  const lastSynced = instance.lastSyncedAt
    ? new Date(instance.lastSyncedAt).toLocaleString()
    : null;

  return (
    <div className="mx-auto flex w-full max-w-2xl flex-col gap-5 px-1 pb-8">
      <Button
        variant="outline"
        size="sm"
        className="w-fit font-display text-sm tracking-[0.2em] text-foreground/70 uppercase hover:text-accent"
        asChild
      >
        <Link href={backHref}>
          <ArrowLeft data-icon="inline-start" />
          {backLabel}
        </Link>
      </Button>

      <Card className={detailCardClass} disableHover disableTap>
        <CardHeader className="border-b border-border/50 space-y-3 pb-4 pt-5">
          <div className="flex flex-wrap items-center gap-2">
            <Badge
              variant="outline"
              className="border-accent/40 font-display text-[0.7rem] tracking-[0.15em] text-accent uppercase"
            >
              {kindLabel}
            </Badge>
            {lastSynced ? (
              <Badge variant="secondary" className="font-mono text-[0.65rem]">
                Synced {lastSynced}
              </Badge>
            ) : null}
          </div>
          <CardTitle className="font-display text-3xl tracking-[0.08em] text-gradient-gold">
            {instance.name}
          </CardTitle>
          <CardDescription className="font-serif text-left text-[1rem] leading-relaxed text-foreground/75">
            {instance.description || "No description provided."}
          </CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-5 py-5">
          {children}

          <Separator className="bg-border/60" />

          <DetailSection
            title="Danger zone"
            description="Remove this instance from Lerevar. You can optionally delete its files from disk."
          >
            <DeleteInstanceSection instance={instance} backHref={backHref} />
          </DetailSection>
        </CardContent>
      </Card>
      {footer}
    </div>
  );
}

function DetailSection({
  title,
  description,
  children,
}: {
  title: string;
  description?: string;
  children: ReactNode;
}) {
  return (
    <section className="flex flex-col gap-3">
      <div>
        <h3 className="font-display text-lg tracking-[0.15em] text-accent uppercase">
          {title}
        </h3>
        {description ? (
          <p className="mt-1 font-serif text-base leading-relaxed tracking-[0.03em] text-foreground/65">
            {description}
          </p>
        ) : null}
      </div>
      {children}
    </section>
  );
}

function PathRow({ label, path }: { label: string; path: string }) {
  return (
    <div className="flex flex-col gap-1 rounded-lg border border-border/50 bg-background/30 px-3 py-2 text-left">
      <span className="font-display text-[0.7rem] tracking-[0.15em] text-foreground/65 uppercase">
        {label}
      </span>
      <code className="truncate font-mono text-[0.8rem] text-foreground/80">
        {path}
      </code>
    </div>
  );
}

function ClientPlayControls({
  instanceId,
  description,
  synced = false,
  syncBusy = false,
  runtimeMismatch = null,
}: {
  instanceId: string;
  description: string;
  synced?: boolean;
  syncBusy?: boolean;
  /** What the host needs of TES3MP, when the installed build is not it. */
  runtimeMismatch?: RuntimeMismatch | null;
}) {
  const client = useInstanceProcess(instanceId, "client", synced);
  // A client on a different TES3MP build from the server it is joining does
  // not work, so the launch waits until they match. The backend refuses it too;
  // this only saves the round trip and explains why.
  const versionBlocked = runtimeMismatch?.enforced ?? false;

  return (
    <DetailSection title="Play" description={description}>
      <Button
        variant="launch"
        className="h-10 w-full text-base"
        disabled={!client.canLaunch || syncBusy || versionBlocked}
        onClick={() => void client.launch()}
      >
        <Play data-icon="inline-start" />
        {client.launching ? "Checking updates…" : "Launch client"}
      </Button>
      {versionBlocked ? (
        <>
          <p className="font-serif text-sm text-destructive">
            Your TES3MP is not the one this server runs. The box above says what
            to do.
          </p>
          <Button
            variant="outline"
            size="sm"
            className="h-10 w-full text-base"
            disabled={!client.canLaunch || syncBusy}
            onClick={() => void client.launch(true)}
          >
            <Play data-icon="inline-start" />
            Launch anyway
          </Button>
        </>
      ) : null}
      <Button
        variant="outline"
        size="sm"
        className="h-10 w-full text-base"
        disabled={!client.running}
        onClick={() => void client.stop()}
      >
        <Square data-icon="inline-start" />
        Stop client
      </Button>
      {client.busyElsewhere ? (
        <p className="font-serif text-sm text-foreground/60">
          Another client is already running. Stop it from the right side panel
          first.
        </p>
      ) : null}
    </DetailSection>
  );
}

function OwnedPlaySection({ instance }: { instance: InstanceConfig }) {
  const client = useInstanceProcess(instance.id, "client");
  const server = useInstanceProcess(instance.id, "server");

  return (
    <>
      <DetailSection
        title="Play"
        description="Launch TES3MP using the generated OpenMW launch config for this instance."
      >
        <div className="grid gap-2 sm:grid-cols-2">
          <Button
            variant="launch"
            className="h-10 w-full text-base"
            disabled={!client.canLaunch}
            onClick={() => void client.launch()}
          >
            <Play data-icon="inline-start" />
            Launch client
          </Button>
          <Button
            variant="server"
            className="h-10 w-full text-base"
            disabled={!server.canLaunch}
            onClick={() => void server.launch()}
          >
            <Server data-icon="inline-start" />
            Launch server
          </Button>
        </div>
        <div className="grid gap-2 sm:grid-cols-2">
          <Button
            variant="outline"
            className="h-10 w-full text-base"
            disabled={!client.running}
            onClick={() => void client.stop()}
          >
            <Square data-icon="inline-start" />
            Stop client
          </Button>
          <Button
            variant="outline"
            className="h-10 w-full text-base"
            disabled={!server.running}
            onClick={() => void server.stop()}
          >
            <Square data-icon="inline-start" />
            Stop server
          </Button>
        </div>
        {client.busyElsewhere ? (
          <p className="font-serif text-sm text-foreground/60">
            Another client is already running. Stop it from the right side panel
            first.
          </p>
        ) : null}
        {server.busyElsewhere ? (
          <p className="font-serif text-sm text-foreground/60">
            Another server is already running. Stop it from the left side panel
            first.
          </p>
        ) : null}
        {isWindowsPlatform() ? (
          <p className="font-serif text-sm text-foreground/60">
            Windows asks whether Lerevar and tes3mp-server may be reached from
            the network. Choose Allow for both, or your friends cannot join. It
            asks once for each: to change the answer, open Windows Security,
            Firewall &amp; network protection, Allow an app through firewall.
          </p>
        ) : null}
      </DetailSection>
    </>
  );
}

function OwnedInstanceDetail({ instance }: { instance: InstanceConfig }) {
  return (
    <InstanceDetailShell
      backHref="/owned-instances"
      backLabel="Owned instances"
      kindLabel="Owned"
      instance={instance}
    >
      <RuntimeHealthNotice instanceId={instance.id} />

      <OwnedPlaySection instance={instance} />

      <Separator className="bg-border/60" />

      <DetailSection
        title="Settings"
        description="Edit instance name, server hostname, game port, and password."
      >
        <InstanceEditSection instanceId={instance.id} isSynced={false} />
      </DetailSection>

      <Separator className="bg-border/60" />

      <DetailSection
        title="Suggest this runtime to players"
        description="Advertised to anyone who connects, so they do not have to find the right TES3MP build themselves."
      >
        <RuntimeHintSection instance={instance} />
      </DetailSection>

      <Separator className="bg-border/60" />

      <DetailSection
        title="Link to your TES3MP"
        description="Optional: the web page where your server's TES3MP can be downloaded. Players see it when they choose a TES3MP for your server, and when theirs turns out to be another build. They open it themselves, and Lerevar downloads nothing from it."
      >
        <DownloadPageSection instanceId={instance.id} />
      </DetailSection>

      <Separator className="bg-border/60" />

      <DetailSection
        title="Server settings"
        description="Gameplay rules, graphics, and shader options synced with your manifest."
      >
        <Button variant="secondary" className="h-10 w-full" asChild>
          <Link
            href={`/instances/${encodeURIComponent(instance.id)}/server-settings`}
          >
            <ServerCog data-icon="inline-start" />
            Open server settings
          </Link>
        </Button>
      </DetailSection>

      <Separator className="bg-border/60" />

      <DetailSection
        title="Lerevar sync"
        description="Share mods and settings with connected players. Launching the server hosts the last manifest from the data manager too, if nothing is hosted. Hosting does not rescan or rebuild files."
      >
        <Button
          variant="outline"
          className={cn(
            "h-10 w-full font-display text-base tracking-[0.15em] uppercase",
            "border-accent/40 hover:border-accent/60 hover:bg-accent/5",
          )}
          onClick={() => void activateLerevarSync(instance.id)}
        >
          <Network data-icon="inline-start" />
          Start hosting last manifest
        </Button>
        <p className="font-serif text-sm leading-relaxed text-foreground/60">
          To regenerate the manifest after changing mods, open the data manager
          and use &quot;Save &amp; host manifest&quot;.
        </p>
        <Button variant="secondary" className="h-10 w-full" asChild>
          <Link href={`/instances/${encodeURIComponent(instance.id)}/data`}>
            <Settings2 data-icon="inline-start" />
            Open data manager
          </Link>
        </Button>
      </DetailSection>

      <Separator className="bg-border/60" />

      <DetailSection
        title="Directories"
        description="Open instance folders on disk."
      >
        <div className="grid gap-2 sm:grid-cols-2">
          <Button
            variant="outline"
            className="h-10 w-full font-display text-base tracking-[0.15em] uppercase"
            onClick={() =>
              invoke<void>("open_directory", { path: instance.path })
            }
          >
            <FolderOpen data-icon="inline-start" />
            Instance folder
          </Button>
          <Button
            variant="outline"
            className="h-10 w-full font-display text-base tracking-[0.15em] uppercase"
            onClick={() =>
              invoke<void>("open_directory", { path: instance.dataDir })
            }
          >
            <FolderOpen data-icon="inline-start" />
            Data folder
          </Button>
        </div>
        <div className="flex flex-col gap-2">
          <PathRow label="Instance path" path={instance.path} />
          <PathRow label="Data path" path={instance.dataDir} />
        </div>
      </DetailSection>
    </InstanceDetailShell>
  );
}

function SyncedInstanceSyncPanel({
  sync,
  clientLaunching,
}: {
  sync: ReturnType<typeof useInstanceSync>;
  clientLaunching: boolean;
}) {
  const active = sync.syncing || clientLaunching;

  return (
    <SyncProgressPanel
      progress={sync.progress}
      syncing={active}
      resumeStatus={sync.resumeStatus}
      onCancel={active ? () => void sync.cancelSync() : undefined}
    />
  );
}

function SyncedInstanceDetail({ instance }: { instance: InstanceConfig }) {
  const sync = useInstanceSync(instance.id);
  const client = useInstanceProcess(instance.id, "client", true);
  const replacingRuntime = useBackgroundOperation().isRunning("updateRuntime");
  const syncBusy = sync.syncing || client.launching || replacingRuntime;

  return (
    <InstanceDetailShell
      backHref="/synced-instances"
      backLabel="Synced instances"
      kindLabel="Synced"
      instance={instance}
      footer={<InstanceCoAdminLink instanceId={instance.id} />}
    >
      <SyncedInstanceSyncPanel sync={sync} clientLaunching={client.launching} />

      {sync.gameFilesProblem ? (
        <GameFilesNotice
          problem={sync.gameFilesProblem}
          disabled={syncBusy || client.running}
          onChosen={() => void sync.startSync()}
        />
      ) : null}

      {sync.runtimeMismatch ? (
        <RuntimeMismatchNotice
          instanceId={instance.id}
          instanceName={instance.name}
          mismatch={sync.runtimeMismatch}
          disabled={syncBusy || client.running}
          beforeFirstSync={
            !instance.lastSyncedAt &&
            !sync.syncing &&
            !sync.resumeStatus?.canResume
          }
          onUpdated={sync.setRuntimeMismatch}
        />
      ) : null}

      <RuntimeHealthNotice instanceId={instance.id} />

      <ClientPlayControls
        instanceId={instance.id}
        synced
        syncBusy={syncBusy}
        runtimeMismatch={sync.runtimeMismatch}
        description="Checks the host for mod updates, syncs if needed, then connects to the TES3MP server."
      />

      <Separator className="bg-border/60" />

      <DetailSection
        title="Connection"
        description={
          instance.remoteHost
            ? `Lerevar sync at ${formatSyncAddress(instance.remoteHost, instance.remoteSyncPort)} · TES3MP game port ${instance.tes3mpServerPort ?? "?"}`
            : "Manage your link to this Lerevar server."
        }
      >
        <Button
          variant="outline"
          className={cn(
            "h-10 w-full font-display text-base tracking-[0.15em] uppercase",
            "border-accent/40 hover:border-accent/60 hover:bg-accent/5",
          )}
          disabled={syncBusy || client.running}
          onClick={() => void sync.startSync()}
        >
          {syncBusy ? (
            <RefreshCw className="animate-spin" data-icon="inline-start" />
          ) : (
            <Network data-icon="inline-start" />
          )}
          {sync.resumeStatus?.canResume ? "Resume sync" : "Sync from host"}
        </Button>
      </DetailSection>

      <Separator className="bg-border/60" />

      <DetailSection
        title="TES3MP"
        description="The copy of TES3MP you play on this server with. Choosing another keeps the server's mods and your settings."
      >
        <ChooseRuntimeSection
          instance={instance}
          mismatch={sync.runtimeMismatch}
          disabled={syncBusy || client.running}
          onChosen={sync.setRuntimeMismatch}
        />
      </DetailSection>

      <Separator className="bg-border/60" />

      <DetailSection
        title="Settings"
        description="Edit connection name, Lerevar host, sync port, and password."
      >
        <InstanceEditSection instanceId={instance.id} isSynced />
      </DetailSection>

      <Separator className="bg-border/60" />

      <DetailSection
        title="Directories"
        description="Open instance folders on disk."
      >
        <div className="grid gap-2 sm:grid-cols-2">
          <Button
            variant="outline"
            className="h-10 w-full"
            onClick={() =>
              invoke<void>("open_directory", { path: instance.path })
            }
          >
            <FolderOpen data-icon="inline-start" />
            Instance folder
          </Button>
          <Button
            variant="outline"
            className="h-10 w-full"
            onClick={() =>
              invoke<void>("open_directory", { path: instance.dataDir })
            }
          >
            <FolderOpen data-icon="inline-start" />
            Data folder
          </Button>
        </div>
        <PathRow label="Instance path" path={instance.path} />
        <PathRow label="Data path" path={instance.dataDir} />
      </DetailSection>
    </InstanceDetailShell>
  );
}
