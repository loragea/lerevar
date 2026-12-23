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
  normalizePriorities,
  reorderLoadOrderEntries,
  setEntryPriority,
  sortLoadOrderEntries,
} from "@/features/instances/lib/load-order-utils";
import { formatByteSize } from "@/lib/format";
import type {
  InstanceConfig,
  LoadOrder,
  LoadOrderEntry,
  Mo2ModlistImportResult,
  LerevarManifest,
} from "@/types";
import { invoke } from "@tauri-apps/api/core";
import {
  ArrowLeft,
  FolderSync,
  Loader2,
  RefreshCw,
  Save,
  Upload,
} from "lucide-react";
import { useCallback, useEffect, useState, type ComponentProps } from "react";
import { Link } from "wouter";
import { toast } from "sonner";

export const INSTANCE_DATA_CARD_CLASS =
  "gap-0 border-border/80 bg-card/70 py-0 shadow-[0_0_15px_hsl(var(--accent)/0.08)] ring-1 ring-accent/20";

export { sortLoadOrderEntries } from "@/features/instances/lib/load-order-utils";

type InstanceDataManagerProps = {
  instance: InstanceConfig;
  instanceId: string;
};

const BASE_GAME_ESMS = [
  "Morrowind.esm",
  "Tribunal.esm",
  "Bloodmoon.esm",
] as const;

function dedupePluginNamesCaseInsensitive(names: string[]): string[] {
  const seen = new Set<string>();
  const result: string[] = [];
  for (const name of names) {
    const trimmed = name.trim();
    if (!trimmed) continue;
    const key = trimmed.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    result.push(trimmed);
  }
  return result;
}

/** Archives load through `fallback-archive=`, not `content=`, so they have no
 * place in the global content order (the backend drops them from it too). */
function isArchivePlugin(file: string): boolean {
  return file.toLowerCase().endsWith(".bsa");
}

function collectEnabledPluginNames(entries: LoadOrderEntry[]): string[] {
  const names: string[] = [];
  for (const entry of entries) {
    if (!entry.enabled) continue;
    for (const plugin of entry.plugins) {
      if (plugin.enabled && !isArchivePlugin(plugin.file)) {
        names.push(plugin.file);
      }
    }
  }
  return dedupePluginNamesCaseInsensitive(names);
}

function buildEffectiveContentOrder(loadOrder: LoadOrder): string[] {
  const orderedEntries = sortLoadOrderEntries(loadOrder.entries);
  const enabledPlugins = collectEnabledPluginNames(orderedEntries);
  const withBase = loadOrder.baseGameData
    ? [...BASE_GAME_ESMS, ...enabledPlugins]
    : enabledPlugins;
  const seed = loadOrder.contentOrder ?? [];
  const hasAnyBaseInSeed = BASE_GAME_ESMS.some((esm) =>
    seed.some((name) => name.toLowerCase() === esm.toLowerCase()),
  );
  const initial =
    loadOrder.baseGameData && !hasAnyBaseInSeed
      ? [...BASE_GAME_ESMS, ...seed, ...withBase]
      : [...seed, ...withBase];
  return dedupePluginNamesCaseInsensitive(initial).filter((name) =>
    withBase.some(
      (candidate) => candidate.toLowerCase() === name.toLowerCase(),
    ),
  );
}

export function InstanceDataManager({
  instance,
  instanceId,
}: InstanceDataManagerProps) {
  const { runOperation, isRunning } = useBackgroundOperation();
  const [loadOrder, setLoadOrder] = useState<LoadOrder | null>(null);
  const [initialLoading, setInitialLoading] = useState(true);
  const [pendingDeleteEntry, setPendingDeleteEntry] =
    useState<LoadOrderEntry | null>(null);
  const [deletingEntryId, setDeletingEntryId] = useState<string | null>(null);

  const scanning = isRunning("scanInstanceData");
  const saving = isRunning("saveLoadOrder");
  const hosting = isRunning("hostManifest");
  const importingMo2 = isRunning("importMo2Modlist");
  const writingLaunchCfg = isRunning("writeLaunchCfg");
  const operationBusy =
    scanning || saving || hosting || importingMo2 || writingLaunchCfg;

  const clearMo2ContentOrder = (order: LoadOrder): LoadOrder => ({
    ...order,
    contentOrder: null,
  });

  const refresh = useCallback(async () => {
    if (!instanceId) return;
    try {
      const order = await runOperation({
        instanceId,
        instanceName: instance.name,
        kind: "scanInstanceData",
        task: (operationId) =>
          invoke<LoadOrder>("scan_instance_data", {
            instanceId,
            operationId,
          }),
      });
      setLoadOrder(order);
    } catch (error) {
      toast.error(`Failed to scan data directory: ${error}`);
    } finally {
      setInitialLoading(false);
    }
  }, [instance.name, instanceId, runOperation]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const saveLoadOrder = async () => {
    if (!loadOrder) return;
    try {
      const normalized: LoadOrder = {
        ...loadOrder,
        entries: normalizePriorities(loadOrder.entries),
        contentOrder: buildEffectiveContentOrder(loadOrder),
      };
      await runOperation({
        instanceId,
        instanceName: instance.name,
        kind: "saveLoadOrder",
        task: (operationId) =>
          invoke("save_instance_load_order", {
            instanceId,
            loadOrder: normalized,
            operationId,
          }),
      });
      setLoadOrder(normalized);
      toast.success("Load order saved");
    } catch (error) {
      toast.error(`Failed to save: ${error}`);
    }
  };

  const writeLaunchCfg = async () => {
    try {
      const path = await runOperation({
        instanceId,
        instanceName: instance.name,
        kind: "writeLaunchCfg",
        task: (operationId) =>
          invoke<string>("write_instance_launch_cfg", {
            instanceId,
            operationId,
          }),
      });
      toast.success(`Launch config written to ${path}`);
    } catch (error) {
      toast.error(`Failed to write launch config: ${error}`);
    }
  };

  const startHosting = async () => {
    if (!loadOrder) return;
    try {
      const normalized: LoadOrder = {
        ...loadOrder,
        entries: normalizePriorities(loadOrder.entries),
        contentOrder: buildEffectiveContentOrder(loadOrder),
      };
      const manifest = await runOperation({
        instanceId,
        instanceName: instance.name,
        kind: "hostManifest",
        detail: "Saving load order and hashing mod files…",
        task: (operationId) =>
          invoke<LerevarManifest>("save_and_host_instance", {
            instanceId,
            loadOrder: normalized,
            operationId,
          }),
      });
      setLoadOrder(normalized);
      toast.success(
        `Hosting started (${formatByteSize(manifest.totalDownloadBytes)} in manifest)`,
      );
    } catch (error) {
      toast.error(`Failed to start hosting: ${error}`);
    }
  };

  const reorderEntries = useCallback((fromIndex: number, toIndex: number) => {
    setLoadOrder((current) => {
      if (!current) return current;
      return clearMo2ContentOrder({
        ...current,
        entries: reorderLoadOrderEntries(current.entries, fromIndex, toIndex),
      });
    });
  }, []);

  const moveEntry = useCallback((index: number, direction: -1 | 1) => {
    setLoadOrder((current) => {
      if (!current) return current;
      return clearMo2ContentOrder({
        ...current,
        entries: moveEntryByOffset(current.entries, index, direction),
      });
    });
  }, []);

  const updateEntryPriority = (entryId: string, rawPriority: string) => {
    setLoadOrder((current) => {
      if (!current) return current;
      return clearMo2ContentOrder({
        ...current,
        entries: setEntryPriority(current.entries, entryId, rawPriority),
      });
    });
  };

  const toggleEntry = (id: string) => {
    if (!loadOrder) return;
    setLoadOrder(
      clearMo2ContentOrder({
        ...loadOrder,
        entries: loadOrder.entries.map((e) =>
          e.id === id ? { ...e, enabled: !e.enabled } : e,
        ),
      }),
    );
  };

  const deleteEntry = async (entry: LoadOrderEntry) => {
    setDeletingEntryId(entry.id);
    try {
      const updated = await invoke<LoadOrder>("delete_instance_package", {
        instanceId,
        entryId: entry.id,
      });
      setLoadOrder(updated);
      setPendingDeleteEntry(null);
      toast.success(`Deleted "${entry.name}"`);
    } catch (error) {
      toast.error(`Failed to delete directory: ${error}`);
    } finally {
      setDeletingEntryId(null);
    }
  };

  const togglePlugin = (entryId: string, file: string) => {
    if (!loadOrder) return;
    const next: LoadOrder = {
      ...loadOrder,
      entries: loadOrder.entries.map((entry) => {
        if (entry.id !== entryId) return entry;
        return {
          ...entry,
          plugins: entry.plugins.map((p) =>
            p.file === file ? { ...p, enabled: !p.enabled } : p,
          ),
        };
      }),
    };
    next.contentOrder = buildEffectiveContentOrder(next);
    setLoadOrder(next);
  };

  const movePlugin = (entryId: string, index: number, direction: -1 | 1) => {
    if (!loadOrder) return;
    const next: LoadOrder = {
      ...loadOrder,
      entries: loadOrder.entries.map((entry) => {
        if (entry.id !== entryId) return entry;
        const plugins = [...entry.plugins];
        const target = index + direction;
        if (target < 0 || target >= plugins.length) return entry;
        [plugins[index], plugins[target]] = [plugins[target], plugins[index]];
        return { ...entry, plugins };
      }),
    };
    next.contentOrder = buildEffectiveContentOrder(next);
    setLoadOrder(next);
  };

  const importMo2Modlist = async () => {
    try {
      const csvPath = await invoke<string>("open_csv_file_picker");
      const result = await runOperation({
        instanceId,
        instanceName: instance.name,
        kind: "importMo2Modlist",
        detail: "Rescanning and applying load order…",
        task: (operationId) =>
          invoke<Mo2ModlistImportResult>("import_mo2_modlist_csv", {
            instanceId,
            csvPath,
            operationId,
          }),
      });
      setLoadOrder(result.loadOrder);

      const { report } = result;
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

  const sortedEntries = loadOrder
    ? sortLoadOrderEntries(loadOrder.entries)
    : [];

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
            manifest for sync.
          </CardDescription>
        </CardHeader>

        <CardContent className="flex flex-col gap-4 py-5">
          <DataManagerToolbar
            scanning={scanning}
            loadOrder={loadOrder}
            saving={saving}
            hosting={hosting}
            importingMo2={importingMo2}
            writingLaunchCfg={writingLaunchCfg}
            operationBusy={operationBusy}
            onRefresh={() => void refresh()}
            onImportMo2={() => void importMo2Modlist()}
            onSave={() => void saveLoadOrder()}
            onWriteLaunchCfg={() => void writeLaunchCfg()}
            onStartHosting={() => void startHosting()}
          />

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
                initialLoading={initialLoading}
                loadOrder={loadOrder}
                sortedEntries={sortedEntries}
                deletingEntryId={deletingEntryId}
                onToggle={toggleEntry}
                onMoveUp={(index) => moveEntry(index, -1)}
                onMoveDown={(index) => moveEntry(index, 1)}
                onReorder={reorderEntries}
                onPriorityChange={updateEntryPriority}
                onRequestDelete={setPendingDeleteEntry}
              />
            </TabsContent>

            <TabsContent value="plugins" className="mt-4">
              <div className="max-h-[min(60vh,720px)] overflow-y-auto rounded-lg border border-border/40 pr-1">
                <PluginList
                  loadOrder={loadOrder}
                  sortedEntries={sortedEntries}
                  onTogglePlugin={togglePlugin}
                  onMovePlugin={movePlugin}
                  onContentOrderChange={(nextContentOrder) => {
                    setLoadOrder((current) =>
                      current
                        ? {
                            ...current,
                            contentOrder: nextContentOrder,
                          }
                        : current,
                    );
                  }}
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
  saving,
  hosting,
  importingMo2,
  writingLaunchCfg,
  operationBusy,
  onRefresh,
  onImportMo2,
  onSave,
  onWriteLaunchCfg,
  onStartHosting,
}: {
  scanning: boolean;
  loadOrder: LoadOrder | null;
  saving: boolean;
  hosting: boolean;
  importingMo2: boolean;
  writingLaunchCfg: boolean;
  operationBusy: boolean;
  onRefresh: () => void;
  onImportMo2: () => void;
  onSave: () => void;
  onWriteLaunchCfg: () => void;
  onStartHosting: () => void;
}) {
  return (
    <div className="flex flex-wrap gap-2">
      <Button
        variant="outline"
        className="h-10 text-base"
        disabled={scanning}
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
        variant="outline"
        className="h-10 text-base"
        disabled={!loadOrder || operationBusy}
        onClick={onSave}
      >
        {saving ? (
          <Loader2 className="animate-spin" data-icon="inline-start" />
        ) : (
          <Save data-icon="inline-start" />
        )}
        Save order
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
            className="text-primary-foreground"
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
  loadOrder,
  sortedEntries,
  onTogglePlugin,
  onMovePlugin,
  onContentOrderChange,
}: {
  loadOrder: LoadOrder | null;
  sortedEntries: LoadOrderEntry[];
  onTogglePlugin: (entryId: string, file: string) => void;
  onMovePlugin: (entryId: string, index: number, direction: -1 | 1) => void;
  onContentOrderChange: (nextContentOrder: string[]) => void;
}) {
  return (
    <div className="space-y-4 p-1">
      {loadOrder ? (
        <div className="rounded-lg border border-border/50 bg-background/20 p-3">
          <div className="mb-2 space-y-1">
            <p className="font-display text-sm tracking-[0.15em] text-accent uppercase">
              Global plugin load order
            </p>
            <p className="font-serif text-sm text-foreground/65">
              Controls final <code>content=</code> order for launch config. Base
              game ESMs are included and can be reordered with other plugins.
            </p>
          </div>
          <PluginOrderList
            order={buildEffectiveContentOrder(loadOrder)}
            onReorder={onContentOrderChange}
          />
        </div>
      ) : null}

      <PackagePluginList
        entries={sortedEntries}
        onTogglePlugin={(entry, file) => onTogglePlugin(entry.id, file)}
        onMovePlugin={(entry, index, direction) =>
          onMovePlugin(entry.id, index, direction)
        }
      />
    </div>
  );
}
