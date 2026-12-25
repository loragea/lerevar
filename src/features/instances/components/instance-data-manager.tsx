import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import {
  DirectoryList,
  PackagePluginList,
  PluginOrderList,
} from "@/features/instances/components/load-order-lists";
import { useBackgroundOperation } from "@/features/instances/context/background-operation-context";
import {
  moveEntryByOffset,
  movePackageEdit,
  movePluginEdit,
  reorderLoadOrderEntries,
  setEntryPriority,
  sortLoadOrderEntries,
} from "@/features/instances/lib/load-order-utils";
import { useOwnMods } from "@/features/instances/hooks/use-own-mods";
import { formatByteSize } from "@/lib/format";
import { cn } from "@/lib/utils";
import type {
  InstanceConfig,
  LoadOrder,
  LoadOrderEntry,
  Mo2ModlistImportReport,
  LerevarManifest,
  OwnMods,
  PublishedMods,
} from "@/types";
import { invoke } from "@tauri-apps/api/core";
import {
  ArrowLeft,
  FolderSync,
  Loader2,
  RefreshCw,
  Upload,
} from "lucide-react";
import { useState, type ComponentProps } from "react";
import { Link } from "wouter";
import { toast } from "sonner";

export const INSTANCE_DATA_CARD_CLASS =
  "gap-0 border-border/80 bg-card/70 py-0 shadow-[0_0_15px_hsl(var(--accent)/0.08)] ring-1 ring-accent/20";

type InstanceDataManagerProps = {
  instance: InstanceConfig;
  instanceId: string;
};

/** `mods` with `entries` as its mod folders. */
function withEntries(mods: OwnMods, entries: LoadOrderEntry[]): OwnMods {
  return { ...mods, loadOrder: { ...mods.loadOrder, entries } };
}

function changeEntry(
  mods: OwnMods,
  id: string,
  change: (entry: LoadOrderEntry) => LoadOrderEntry,
): OwnMods {
  return withEntries(
    mods,
    mods.loadOrder.entries.map((entry) =>
      entry.id === id ? change(entry) : entry,
    ),
  );
}

export function InstanceDataManager({
  instance,
  instanceId,
}: InstanceDataManagerProps) {
  const { isRunning } = useBackgroundOperation();
  const { mods, loading, edit, operate, scan, remove, reread } = useOwnMods(
    instance,
    instanceId,
  );
  const [pendingDeleteEntry, setPendingDeleteEntry] =
    useState<LoadOrderEntry | null>(null);
  const [deletingEntryId, setDeletingEntryId] = useState<string | null>(null);

  const scanning = isRunning("scanInstanceData");
  const hosting = isRunning("hostManifest");
  const importingMo2 = isRunning("importMo2Modlist");
  const writingLaunchCfg = isRunning("writeLaunchCfg");
  const operationBusy = scanning || hosting || importingMo2 || writingLaunchCfg;
  const loadOrder = mods?.loadOrder ?? null;
  const entries = loadOrder?.entries ?? [];

  const writeLaunchCfg = async () => {
    try {
      const path = await operate("writeLaunchCfg", (operationId) =>
        invoke<string>("write_instance_launch_cfg", {
          instanceId,
          operationId,
        }),
      );
      toast.success(`Launch config written to ${path}`);
    } catch (error) {
      toast.error(`Failed to write launch config: ${error}`);
    }
  };

  const startHosting = async () => {
    try {
      const manifest = await operate(
        "hostManifest",
        (operationId) =>
          invoke<LerevarManifest>("set_hosting_instance", {
            instanceId,
            operationId,
          }),
        "Hashing mod files…",
      );
      toast.success(
        `Hosting started (${formatByteSize(manifest.totalDownloadBytes)} in manifest)`,
      );
    } catch (error) {
      toast.error(`Failed to start hosting: ${error}`);
    }
    await reread();
  };

  /** Gives `moved` the place it has in `next`. */
  const moveEntry = (
    moved: LoadOrderEntry | undefined,
    next: LoadOrderEntry[],
  ) => {
    const change = movePackageEdit(entries, next, moved);
    if (change) edit(change, (current) => withEntries(current, next));
  };

  const toggleEntry = (id: string) => {
    const entry = entries.find((item) => item.id === id);
    if (!entry) return;
    const enabled = !entry.enabled;
    edit(
      { kind: "setPackageEnabled", package: entry.relativeDir, enabled },
      (current) => changeEntry(current, id, (item) => ({ ...item, enabled })),
    );
  };

  const togglePlugin = (entry: LoadOrderEntry, file: string) => {
    const enabled = !entry.plugins.find((plugin) => plugin.file === file)
      ?.enabled;
    edit(
      {
        kind: "setPluginEnabled",
        package: entry.relativeDir,
        plugin: file,
        enabled,
      },
      (current) =>
        changeEntry(current, entry.id, (item) => ({
          ...item,
          plugins: item.plugins.map((plugin) =>
            plugin.file === file ? { ...plugin, enabled } : plugin,
          ),
        })),
    );
  };

  const deleteEntry = async (entry: LoadOrderEntry) => {
    setDeletingEntryId(entry.id);
    try {
      await remove(entry.id);
      setPendingDeleteEntry(null);
      toast.success(`Deleted "${entry.name}"`);
    } catch (error) {
      toast.error(`Failed to delete directory: ${error}`);
    } finally {
      setDeletingEntryId(null);
    }
  };

  const importMo2Modlist = async () => {
    try {
      const csvPath = await invoke<string>("open_csv_file_picker");
      const report = await operate(
        "importMo2Modlist",
        (operationId) =>
          invoke<Mo2ModlistImportReport>("import_mo2_modlist_csv", {
            instanceId,
            csvPath,
            operationId,
          }),
        "Rescanning and applying load order…",
      );
      await reread();
      toast.success(
        `Imported MO2 load order (${report.matchedMods} mods, ${report.importedPlugins} plugins)`,
      );

      if (report.missingModDirectories.length > 0) {
        toast.warning(
          `${report.missingModDirectories.length} CSV mod folders were not found after rescan`,
        );
      }
      if (report.missingPlugins.length > 0) {
        toast.warning(
          `${report.missingPlugins.length} CSV plugins were not found on disk`,
        );
      }
    } catch (error) {
      const message = String(error);
      if (message.includes("No file selected")) {
        return;
      }
      toast.error(`Failed to import MO2 CSV: ${error}`);
    }
  };

  const sortedEntries = sortLoadOrderEntries(entries);

  return (
    <div className="mx-auto flex w-full max-w-3xl flex-col gap-5 px-1 pb-10">
      <Button
        variant="outline"
        size="sm"
        className="w-fit font-display text-sm tracking-[0.2em] text-foreground/70 uppercase hover:text-accent"
        asChild
      >
        <Link href={`/instances/${encodeURIComponent(instanceId)}`}>
          <ArrowLeft data-icon="inline-start" />
          Instance detail
        </Link>
      </Button>

      <Card className={INSTANCE_DATA_CARD_CLASS} disableHover disableTap>
        <CardHeader className="border-b border-border/50 space-y-2 pb-4 pt-5">
          <CardTitle className="font-display text-3xl tracking-[0.08em] text-gradient-gold">
            Data manager
          </CardTitle>
          <CardDescription className="font-serif text-left text-base leading-relaxed text-foreground/75">
            {instance.name} — order mod folders and plugins, then publish a
            manifest for sync. Each change is saved as you make it.
          </CardDescription>
        </CardHeader>

        <CardContent className="flex flex-col gap-4 py-5">
          <DataManagerToolbar
            scanning={scanning}
            loadOrder={loadOrder}
            hosting={hosting}
            importingMo2={importingMo2}
            writingLaunchCfg={writingLaunchCfg}
            operationBusy={operationBusy}
            onRefresh={() => void scan()}
            onImportMo2={() => void importMo2Modlist()}
            onWriteLaunchCfg={() => void writeLaunchCfg()}
            onStartHosting={() => void startHosting()}
          />

          {mods ? <Published published={mods.published} /> : null}

          {loadOrder?.baseGameData ? (
            <p className="font-mono text-sm text-foreground/60 truncate">
              Base game: {loadOrder.baseGameData}
            </p>
          ) : null}

          <Tabs defaultValue="directories">
            <TabsList variant="line" className="w-full justify-start">
              <TabsTrigger value="directories">Directories</TabsTrigger>
              <TabsTrigger value="plugins">Plugins</TabsTrigger>
            </TabsList>

            <TabsContent value="directories" className="mt-4">
              <DataDirectoryList
                initialLoading={loading}
                loadOrder={loadOrder}
                sortedEntries={sortedEntries}
                disabled={operationBusy}
                deletingEntryId={deletingEntryId}
                onToggle={toggleEntry}
                onMoveUp={(index) =>
                  moveEntry(
                    sortedEntries[index],
                    moveEntryByOffset(entries, index, -1),
                  )
                }
                onMoveDown={(index) =>
                  moveEntry(
                    sortedEntries[index],
                    moveEntryByOffset(entries, index, 1),
                  )
                }
                onReorder={(from, to) =>
                  moveEntry(
                    sortedEntries[from],
                    reorderLoadOrderEntries(entries, from, to),
                  )
                }
                onPriorityChange={(id, priority) =>
                  moveEntry(
                    entries.find((entry) => entry.id === id),
                    setEntryPriority(entries, id, priority),
                  )
                }
                onRequestDelete={setPendingDeleteEntry}
              />
            </TabsContent>

            <TabsContent value="plugins" className="mt-4">
              <div className="max-h-[min(60vh,720px)] overflow-y-auto rounded-lg border border-border/40 pr-1">
                <PluginList
                  mods={mods}
                  sortedEntries={sortedEntries}
                  disabled={operationBusy}
                  onTogglePlugin={togglePlugin}
                  onEdit={edit}
                />
              </div>
            </TabsContent>
          </Tabs>
        </CardContent>
      </Card>

      <DeletePackageDialog
        entry={pendingDeleteEntry}
        deleting={pendingDeleteEntry?.id === deletingEntryId}
        onOpenChange={(open) => {
          if (!open && pendingDeleteEntry?.id !== deletingEntryId) {
            setPendingDeleteEntry(null);
          }
        }}
        onConfirm={() => {
          if (pendingDeleteEntry) {
            void deleteEntry(pendingDeleteEntry);
          }
        }}
      />
    </div>
  );
}

function DataManagerToolbar({
  scanning,
  loadOrder,
  hosting,
  importingMo2,
  writingLaunchCfg,
  operationBusy,
  onRefresh,
  onImportMo2,
  onWriteLaunchCfg,
  onStartHosting,
}: {
  scanning: boolean;
  loadOrder: LoadOrder | null;
  hosting: boolean;
  importingMo2: boolean;
  writingLaunchCfg: boolean;
  operationBusy: boolean;
  onRefresh: () => void;
  onImportMo2: () => void;
  onWriteLaunchCfg: () => void;
  onStartHosting: () => void;
}) {
  return (
    <div className="flex flex-wrap gap-2">
      <Button
        variant="outline"
        className="h-10 text-base"
        disabled={operationBusy}
        onClick={onRefresh}
      >
        {scanning ? (
          <Loader2 className="animate-spin" data-icon="inline-start" />
        ) : (
          <RefreshCw data-icon="inline-start" />
        )}
        {scanning ? "Scanning…" : "Rescan"}
      </Button>
      <Button
        variant="outline"
        className="h-10 text-base"
        disabled={operationBusy}
        onClick={onImportMo2}
      >
        {importingMo2 ? (
          <Loader2 className="animate-spin" data-icon="inline-start" />
        ) : (
          <Upload data-icon="inline-start" />
        )}
        Import MO2 CSV
      </Button>
      <Button
        variant="secondary"
        className="h-10 text-base"
        disabled={!loadOrder || operationBusy}
        onClick={onWriteLaunchCfg}
      >
        {writingLaunchCfg ? (
          <Loader2 className="animate-spin" data-icon="inline-start" />
        ) : null}
        Write launch cfg
      </Button>
      <Button
        variant="launch"
        className="h-10 text-base"
        disabled={!loadOrder || operationBusy}
        onClick={onStartHosting}
      >
        {hosting ? (
          <Loader2 className="animate-spin" data-icon="inline-start" />
        ) : (
          <FolderSync data-icon="inline-start" />
        )}
        Save & host manifest
      </Button>
    </div>
  );
}

function DeletePackageDialog({
  entry,
  deleting,
  onOpenChange,
  onConfirm,
}: {
  entry: LoadOrderEntry | null;
  deleting: boolean;
  onOpenChange: (open: boolean) => void;
  onConfirm: () => void;
}) {
  return (
    <AlertDialog open={entry !== null} onOpenChange={onOpenChange}>
      <AlertDialogContent className="data-[size=default]:max-w-md data-[size=default]:sm:max-w-lg">
        <AlertDialogHeader className="text-left">
          <AlertDialogTitle className="font-display text-xl tracking-[0.06em]">
            Delete mod directory?
          </AlertDialogTitle>
          <AlertDialogDescription asChild>
            <div className="space-y-3 text-left text-sm leading-relaxed text-muted-foreground">
              <p>
                This permanently removes the folder and every file inside it
                from this instance. This cannot be undone.
              </p>
              {entry ? (
                <>
                  <div className="rounded-md border border-destructive/30 bg-destructive/5 px-3 py-2">
                    <p className="font-display text-base text-foreground">
                      {entry.name}
                    </p>
                    <p className="font-mono text-xs text-foreground/70">
                      {entry.relativeDir}
                    </p>
                  </div>
                  <p>
                    If a manifest is published for this instance, it will be
                    updated to match. Synced clients will remove this package on
                    their next sync.
                  </p>
                </>
              ) : null}
            </div>
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel disabled={deleting}>Cancel</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={deleting}
            onClick={(event) => {
              event.preventDefault();
              onConfirm();
            }}
          >
            {deleting ? (
              <>
                <Loader2 className="animate-spin" data-icon="inline-start" />
                Deleting…
              </>
            ) : (
              "Delete permanently"
            )}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

function DataDirectoryList({
  initialLoading,
  loadOrder,
  ...list
}: {
  initialLoading: boolean;
  loadOrder: LoadOrder | null;
} & ComponentProps<typeof DirectoryList>) {
  if (initialLoading && !loadOrder) {
    return <p className="font-serif text-base text-foreground/65">Scanning…</p>;
  }

  if (list.sortedEntries.length === 0) {
    return (
      <p className="font-serif text-base leading-relaxed text-foreground/65">
        No packages found. Add mod folders directly in the instance data
        directory, then rescan.
      </p>
    );
  }

  return <DirectoryList {...list} />;
}

function PluginList({
  mods,
  sortedEntries,
  disabled,
  onTogglePlugin,
  onEdit,
}: {
  mods: OwnMods | null;
  sortedEntries: LoadOrderEntry[];
  disabled: boolean;
  onTogglePlugin: (entry: LoadOrderEntry, file: string) => void;
  onEdit: ReturnType<typeof useOwnMods>["edit"];
}) {
  return (
    <div className="space-y-4 p-1">
      {mods ? (
        <div className="rounded-lg border border-border/50 bg-background/20 p-3">
          <div className="mb-2 space-y-2">
            <p className="font-display text-sm tracking-[0.15em] text-accent uppercase">
              Global plugin load order
            </p>
            <p className="font-serif text-sm text-foreground/65">
              {mods.pluginsSortedByLerevar
                ? "Lerevar sorts the plugins, so that each comes after those it needs. Move one, and the order is yours to keep from then on."
                : "This order was set by hand. A new plugin comes last."}
            </p>
            {mods.pluginsSortedByLerevar ? null : (
              <Button
                variant="outline"
                size="sm"
                disabled={disabled}
                onClick={() => onEdit({ kind: "sortPluginsOnHost" })}
              >
                Let Lerevar sort them
              </Button>
            )}
          </div>
          <PluginOrderList
            order={mods.pluginOrder}
            disabled={disabled}
            onReorder={(next, moved) =>
              onEdit(movePluginEdit(next, moved), (current) => ({
                ...current,
                pluginOrder: next,
                pluginsSortedByLerevar: false,
              }))
            }
          />
        </div>
      ) : null}

      <PackagePluginList
        entries={sortedEntries}
        disabled={disabled}
        onTogglePlugin={onTogglePlugin}
      />
    </div>
  );
}

/** Whether players get the list on this page. */
function Published({ published }: { published: PublishedMods }) {
  const other = published.kind === "other";
  return (
    <p
      role="status"
      className={cn(
        "rounded-md border px-3 py-2 font-serif text-base leading-relaxed",
        other
          ? "border-accent/50 bg-accent/10 text-foreground"
          : "border-border/50 text-foreground/70",
      )}
    >
      {published.kind === "none"
        ? "Players get no mods from this instance yet. When the list is ready, press “Save & host manifest”."
        : published.kind === "same"
          ? "This is the list that players get. If you change files inside a mod folder, press “Save & host manifest” again."
          : `Players do not get your latest changes yet. They get the list from ${new Date(published.generatedAt).toLocaleString()} until you press “Save & host manifest”.`}
    </p>
  );
}
