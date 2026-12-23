import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";
import type { LoadOrderEntry } from "@/types";
import {
  DndContext,
  DragOverlay,
  KeyboardSensor,
  PointerSensor,
  closestCenter,
  type DragEndEvent,
  type DragStartEvent,
  useSensor,
  useSensors,
} from "@dnd-kit/core";
import {
  SortableContext,
  sortableKeyboardCoordinates,
  useSortable,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import {
  ArrowDown,
  ArrowUp,
  GripVertical,
  Loader2,
  Trash2,
} from "lucide-react";
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type HTMLAttributes,
  type ReactNode,
} from "react";

/** The packages of a load order, to be turned on and off, moved and removed. */
export function DirectoryList({
  sortedEntries,
  disabled = false,
  renderState,
  deletingEntryId,
  onToggle,
  onMoveUp,
  onMoveDown,
  onReorder,
  onPriorityChange,
  onRequestDelete,
}: {
  sortedEntries: LoadOrderEntry[];
  disabled?: boolean;
  /** Something to say about a package, beside its kind. */
  renderState?: (entry: LoadOrderEntry) => ReactNode;
  deletingEntryId: string | null;
  onToggle: (id: string) => void;
  onMoveUp: (index: number) => void;
  onMoveDown: (index: number) => void;
  onReorder: (fromIndex: number, toIndex: number) => void;
  onPriorityChange: (entryId: string, rawPriority: string) => void;
  onRequestDelete: (entry: LoadOrderEntry) => void;
}) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const [activeEntryId, setActiveEntryId] = useState<string | null>(null);
  const [overlayWidth, setOverlayWidth] = useState<number | undefined>();

  const sensors = useSensors(
    useSensor(PointerSensor, {
      activationConstraint: { distance: 6 },
    }),
    useSensor(KeyboardSensor, {
      coordinateGetter: sortableKeyboardCoordinates,
    }),
  );

  const activeEntry = activeEntryId
    ? sortedEntries.find((entry) => entry.id === activeEntryId)
    : null;

  const handleDragStart = (event: DragStartEvent) => {
    setOverlayWidth(scrollRef.current?.clientWidth);
    setActiveEntryId(String(event.active.id));
  };

  const handleDragEnd = (event: DragEndEvent) => {
    setActiveEntryId(null);
    setOverlayWidth(undefined);
    const { active, over } = event;
    if (!over || active.id === over.id) return;

    const fromIndex = sortedEntries.findIndex(
      (entry) => entry.id === active.id,
    );
    const toIndex = sortedEntries.findIndex((entry) => entry.id === over.id);
    if (fromIndex < 0 || toIndex < 0) return;

    onReorder(fromIndex, toIndex);
  };

  const handleDragCancel = () => {
    setActiveEntryId(null);
    setOverlayWidth(undefined);
  };

  return (
    <DndContext
      sensors={sensors}
      collisionDetection={closestCenter}
      onDragStart={handleDragStart}
      onDragEnd={handleDragEnd}
      onDragCancel={handleDragCancel}
    >
      <div
        ref={scrollRef}
        className="max-h-[min(60vh,720px)] overflow-y-auto rounded-lg border border-border/40 pr-1"
      >
        <SortableContext
          items={sortedEntries.map((entry) => entry.id)}
          strategy={verticalListSortingStrategy}
        >
          <div className="space-y-2 p-1">
            {sortedEntries.map((entry, index) => (
              <SortableDirectoryRow
                key={entry.id}
                entry={entry}
                index={index}
                total={sortedEntries.length}
                deleting={deletingEntryId === entry.id}
                disabled={disabled}
                state={renderState?.(entry)}
                onToggle={() => onToggle(entry.id)}
                onMoveUp={() => onMoveUp(index)}
                onMoveDown={() => onMoveDown(index)}
                onPriorityChange={(value) => onPriorityChange(entry.id, value)}
                onRequestDelete={() => onRequestDelete(entry)}
              />
            ))}
          </div>
        </SortableContext>
      </div>

      <DragOverlay dropAnimation={{ duration: 180, easing: "ease-out" }}>
        {activeEntry ? (
          <div style={{ width: overlayWidth }} className="max-w-full">
            <DirectoryRowShell
              entry={activeEntry}
              index={sortedEntries.findIndex(
                (entry) => entry.id === activeEntry.id,
              )}
              total={sortedEntries.length}
              isOverlay
              state={renderState?.(activeEntry)}
              onToggle={() => {}}
              onMoveUp={() => {}}
              onMoveDown={() => {}}
              onPriorityChange={() => {}}
              onRequestDelete={() => {}}
            />
          </div>
        ) : null}
      </DragOverlay>
    </DndContext>
  );
}

function SortableDirectoryRow({
  entry,
  index,
  total,
  deleting,
  disabled,
  state,
  onToggle,
  onMoveUp,
  onMoveDown,
  onPriorityChange,
  onRequestDelete,
}: {
  entry: LoadOrderEntry;
  index: number;
  total: number;
  deleting: boolean;
  disabled: boolean;
  state?: ReactNode;
  onToggle: () => void;
  onMoveUp: () => void;
  onMoveDown: () => void;
  onPriorityChange: (rawPriority: string) => void;
  onRequestDelete: () => void;
}) {
  const {
    attributes,
    listeners,
    setNodeRef,
    transform,
    transition,
    isDragging,
  } = useSortable({ id: entry.id, disabled });

  const style = {
    transform: CSS.Transform.toString(transform),
    transition,
  };

  return (
    <div
      ref={setNodeRef}
      style={style}
      className={cn(isDragging && "opacity-40")}
    >
      <DirectoryRowShell
        entry={entry}
        index={index}
        total={total}
        deleting={deleting}
        disabled={disabled}
        state={state}
        dragHandleProps={{ ...attributes, ...listeners }}
        onToggle={onToggle}
        onMoveUp={onMoveUp}
        onMoveDown={onMoveDown}
        onPriorityChange={onPriorityChange}
        onRequestDelete={onRequestDelete}
      />
    </div>
  );
}

/** The plugins in the order the game loads them, to be moved. */
export function PluginOrderList({
  order,
  disabled = false,
  onReorder,
}: {
  order: string[];
  disabled?: boolean;
  /** `moved` is the plugin whose place in `next` is another one. */
  onReorder: (next: string[], moved: string) => void;
}) {
  const [activePluginId, setActivePluginId] = useState<string | null>(null);
  const [overlayWidth, setOverlayWidth] = useState<number | undefined>();
  const scrollRef = useRef<HTMLDivElement>(null);

  const sensors = useSensors(
    useSensor(PointerSensor, {
      activationConstraint: { distance: 6 },
    }),
    useSensor(KeyboardSensor, {
      coordinateGetter: sortableKeyboardCoordinates,
    }),
  );

  const activePlugin = activePluginId
    ? (order.find((plugin) => plugin.toLowerCase() === activePluginId) ?? null)
    : null;

  const moveGlobalPlugin = useCallback(
    (fromIndex: number, toIndex: number) => {
      if (
        fromIndex < 0 ||
        toIndex < 0 ||
        fromIndex >= order.length ||
        toIndex >= order.length ||
        fromIndex === toIndex
      ) {
        return;
      }
      const next = [...order];
      const [moved] = next.splice(fromIndex, 1);
      next.splice(toIndex, 0, moved);
      onReorder(next, moved);
    },
    [order, onReorder],
  );

  const handlePluginDragStart = (event: DragStartEvent) => {
    setOverlayWidth(scrollRef.current?.clientWidth);
    setActivePluginId(String(event.active.id));
  };

  const handlePluginDragEnd = (event: DragEndEvent) => {
    setActivePluginId(null);
    setOverlayWidth(undefined);
    const { active, over } = event;
    if (!over || active.id === over.id) return;

    const fromIndex = order.findIndex(
      (plugin) => plugin.toLowerCase() === String(active.id),
    );
    const toIndex = order.findIndex(
      (plugin) => plugin.toLowerCase() === String(over.id),
    );
    moveGlobalPlugin(fromIndex, toIndex);
  };

  const handlePluginDragCancel = () => {
    setActivePluginId(null);
    setOverlayWidth(undefined);
  };

  return (
    <DndContext
      sensors={sensors}
      collisionDetection={closestCenter}
      onDragStart={handlePluginDragStart}
      onDragEnd={handlePluginDragEnd}
      onDragCancel={handlePluginDragCancel}
    >
      <div
        ref={scrollRef}
        className="max-h-[min(38vh,420px)] overflow-y-auto rounded-lg border border-border/40 pr-1"
      >
        <SortableContext
          items={order.map((plugin) => plugin.toLowerCase())}
          strategy={verticalListSortingStrategy}
        >
          <div className="space-y-1 p-1">
            {order.map((plugin, index) => (
              <SortablePluginOrderRow
                key={plugin.toLowerCase()}
                plugin={plugin}
                index={index}
                total={order.length}
                disabled={disabled}
                onMoveUp={() => moveGlobalPlugin(index, index - 1)}
                onMoveDown={() => moveGlobalPlugin(index, index + 1)}
              />
            ))}
          </div>
        </SortableContext>
      </div>
      <DragOverlay dropAnimation={{ duration: 180, easing: "ease-out" }}>
        {activePlugin ? (
          <div style={{ width: overlayWidth }} className="max-w-full">
            <PluginOrderRowShell
              plugin={activePlugin}
              index={order.findIndex(
                (entry) => entry.toLowerCase() === activePlugin.toLowerCase(),
              )}
              total={order.length}
              isOverlay
              onMoveUp={() => {}}
              onMoveDown={() => {}}
            />
          </div>
        ) : null}
      </DragOverlay>
    </DndContext>
  );
}

/** Each package's plugins, to be turned on and off. */
export function PackagePluginList({
  entries,
  disabled = false,
  offLabel = "Dir disabled",
  emptyText = "No plugins detected in scanned folders.",
  onTogglePlugin,
  onMovePlugin,
}: {
  entries: LoadOrderEntry[];
  disabled?: boolean;
  /** Said of a package that is turned off. */
  offLabel?: string;
  /** Said if no package has plugins. */
  emptyText?: string;
  onTogglePlugin: (entry: LoadOrderEntry, file: string) => void;
  /** Without it, the order inside a package is not offered. */
  onMovePlugin?: (
    entry: LoadOrderEntry,
    index: number,
    direction: -1 | 1,
  ) => void;
}) {
  const withPlugins = entries.filter((entry) => entry.plugins.length > 0);
  if (withPlugins.length === 0) {
    return (
      <p className="font-serif text-base text-foreground/65">{emptyText}</p>
    );
  }

  return (
    <>
      {withPlugins.map((entry) => (
        <div
          key={entry.id}
          className="rounded-lg border border-border/50 bg-background/20 p-3"
        >
          <div className="mb-2 flex items-center gap-2">
            <span className="font-display text-sm tracking-[0.15em] text-accent uppercase">
              {entry.name}
            </span>
            {!entry.enabled ? (
              <Badge variant="secondary" className="text-xs">
                {offLabel}
              </Badge>
            ) : null}
          </div>
          <ul className="space-y-1">
            {entry.plugins.map((plugin, pluginIndex) => (
              <li
                key={plugin.file}
                className="flex items-center justify-between gap-2 rounded-md px-2 py-1.5 hover:bg-muted/40"
              >
                <label className="flex flex-1 cursor-pointer items-center gap-2 font-mono text-sm">
                  <input
                    type="checkbox"
                    checked={plugin.enabled}
                    disabled={disabled || !entry.enabled}
                    onChange={() => onTogglePlugin(entry, plugin.file)}
                  />
                  {plugin.file}
                </label>
                {onMovePlugin ? (
                  <div className="flex gap-1">
                    <Button
                      variant="outline"
                      size="icon-sm"
                      disabled={pluginIndex === 0}
                      onClick={() => onMovePlugin(entry, pluginIndex, -1)}
                    >
                      <ArrowUp />
                    </Button>
                    <Button
                      variant="outline"
                      size="icon-sm"
                      disabled={pluginIndex === entry.plugins.length - 1}
                      onClick={() => onMovePlugin(entry, pluginIndex, 1)}
                    >
                      <ArrowDown />
                    </Button>
                  </div>
                ) : null}
              </li>
            ))}
          </ul>
        </div>
      ))}
    </>
  );
}

function SortablePluginOrderRow({
  plugin,
  index,
  total,
  disabled,
  onMoveUp,
  onMoveDown,
}: {
  plugin: string;
  index: number;
  total: number;
  disabled: boolean;
  onMoveUp: () => void;
  onMoveDown: () => void;
}) {
  const {
    attributes,
    listeners,
    setNodeRef,
    transform,
    transition,
    isDragging,
  } = useSortable({ id: plugin.toLowerCase(), disabled });

  const style = {
    transform: CSS.Transform.toString(transform),
    transition,
  };

  return (
    <div
      ref={setNodeRef}
      style={style}
      className={cn(isDragging && "opacity-40")}
    >
      <PluginOrderRowShell
        plugin={plugin}
        index={index}
        total={total}
        disabled={disabled}
        dragHandleProps={{ ...attributes, ...listeners }}
        onMoveUp={onMoveUp}
        onMoveDown={onMoveDown}
      />
    </div>
  );
}

function PluginOrderRowShell({
  plugin,
  index,
  total,
  dragHandleProps,
  isOverlay = false,
  disabled = false,
  onMoveUp,
  onMoveDown,
}: {
  plugin: string;
  index: number;
  total: number;
  dragHandleProps?: HTMLAttributes<HTMLButtonElement>;
  isOverlay?: boolean;
  disabled?: boolean;
  onMoveUp: () => void;
  onMoveDown: () => void;
}) {
  return (
    <div
      className={cn(
        "flex items-center gap-2 rounded-md border border-border/50 bg-card px-2 py-1.5",
        isOverlay &&
          "cursor-grabbing shadow-[0_12px_40px_hsl(var(--background)/0.45)] ring-2 ring-accent/40",
      )}
    >
      <button
        type="button"
        aria-label="Drag to reorder plugin"
        className="inline-flex size-8 shrink-0 cursor-grab touch-none items-center justify-center rounded-md text-foreground/45 hover:bg-muted/40 hover:text-foreground/75 active:cursor-grabbing"
        {...dragHandleProps}
      >
        <GripVertical className="size-4" />
      </button>
      <span className="flex-1 font-mono text-sm">{plugin}</span>
      <div className="flex gap-1">
        <Button
          type="button"
          variant="outline"
          size="icon-sm"
          disabled={isOverlay || disabled || index === 0}
          aria-label={`Move ${plugin} up`}
          onClick={onMoveUp}
        >
          <ArrowUp />
        </Button>
        <Button
          type="button"
          variant="outline"
          size="icon-sm"
          disabled={isOverlay || disabled || index === total - 1}
          aria-label={`Move ${plugin} down`}
          onClick={onMoveDown}
        >
          <ArrowDown />
        </Button>
      </div>
    </div>
  );
}

function PriorityInput({
  value,
  disabled,
  onCommit,
}: {
  value: number;
  disabled?: boolean;
  onCommit: (rawPriority: string) => void;
}) {
  const [draft, setDraft] = useState(String(value));

  useEffect(() => {
    setDraft(String(value));
  }, [value]);

  const commitIfChanged = () => {
    const parsed = Number.parseInt(draft, 10);
    if (Number.isNaN(parsed) || parsed < 1 || parsed === value) {
      setDraft(String(value));
      return;
    }
    onCommit(draft);
  };

  return (
    <Input
      type="number"
      min={1}
      inputMode="numeric"
      aria-label="Load order priority"
      disabled={disabled}
      value={draft}
      onChange={(event) => setDraft(event.target.value)}
      onBlur={commitIfChanged}
      onKeyDown={(event) => {
        if (event.key === "Enter") {
          event.currentTarget.blur();
        }
      }}
      onMouseDown={(event) => event.stopPropagation()}
      className="h-9 w-[4.5rem] shrink-0 px-2 text-center font-mono text-sm"
    />
  );
}

function TruncatedText({
  text,
  className,
}: {
  text: string;
  className?: string;
}) {
  const ref = useRef<HTMLSpanElement>(null);
  const [truncated, setTruncated] = useState(false);

  useEffect(() => {
    const element = ref.current;
    if (!element) return;

    const measure = () => {
      setTruncated(element.scrollWidth > element.clientWidth + 1);
    };

    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [text]);

  return (
    <span
      ref={ref}
      className={cn("block truncate", className)}
      title={truncated ? text : undefined}
    >
      {text}
    </span>
  );
}

function DirectoryRowLabels({
  title,
  subtitle,
}: {
  title: string;
  subtitle: string;
}) {
  return (
    <div className="min-w-0 flex-1">
      <TruncatedText
        text={title}
        className="font-display text-base text-foreground"
      />
      <TruncatedText
        text={subtitle}
        className="font-mono text-sm text-foreground/55"
      />
    </div>
  );
}

function DirectoryRowShell({
  entry,
  index,
  total,
  dragHandleProps,
  isOverlay = false,
  deleting = false,
  disabled = false,
  state,
  onToggle,
  onMoveUp,
  onMoveDown,
  onPriorityChange,
  onRequestDelete,
}: {
  entry: LoadOrderEntry;
  index: number;
  total: number;
  dragHandleProps?: HTMLAttributes<HTMLButtonElement>;
  isOverlay?: boolean;
  deleting?: boolean;
  disabled?: boolean;
  state?: ReactNode;
  onToggle: () => void;
  onMoveUp: () => void;
  onMoveDown: () => void;
  onPriorityChange: (rawPriority: string) => void;
  onRequestDelete: () => void;
}) {
  const fixed = isOverlay || deleting || disabled;

  return (
    <div
      data-directory-row
      className={cn(
        "flex items-center gap-2 rounded-lg border border-border/50 bg-card px-3 py-3 transition-colors",
        !entry.enabled && "opacity-50",
        deleting && "opacity-60",
        isOverlay &&
          "cursor-grabbing shadow-[0_12px_40px_hsl(var(--background)/0.45)] ring-2 ring-accent/40",
      )}
    >
      <button
        type="button"
        aria-label="Drag to reorder"
        className="inline-flex size-9 shrink-0 cursor-grab touch-none items-center justify-center rounded-md text-foreground/45 hover:bg-muted/40 hover:text-foreground/75 active:cursor-grabbing"
        {...dragHandleProps}
      >
        <GripVertical className="size-4" />
      </button>
      <label className="flex min-w-0 flex-1 cursor-pointer items-center gap-2">
        <input
          type="checkbox"
          checked={entry.enabled}
          onChange={onToggle}
          disabled={isOverlay || disabled}
        />
        <DirectoryRowLabels title={entry.name} subtitle={entry.relativeDir} />
      </label>
      <PriorityInput
        value={entry.priority}
        disabled={isOverlay || disabled}
        onCommit={onPriorityChange}
      />
      {state}
      <Badge
        variant="outline"
        className="hidden shrink-0 text-xs uppercase sm:inline-flex"
      >
        {entry.kind}
      </Badge>
      <div className="flex shrink-0 gap-1">
        <Button
          type="button"
          variant="outline"
          size="icon-sm"
          disabled={fixed || index === 0}
          aria-label={`Move ${entry.name} up`}
          onClick={onMoveUp}
        >
          <ArrowUp />
        </Button>
        <Button
          type="button"
          variant="outline"
          size="icon-sm"
          disabled={fixed || index === total - 1}
          aria-label={`Move ${entry.name} down`}
          onClick={onMoveDown}
        >
          <ArrowDown />
        </Button>
        <Button
          type="button"
          variant="outline"
          size="icon-sm"
          disabled={fixed}
          aria-label={`Delete ${entry.name}`}
          className="text-destructive hover:bg-destructive/10 hover:text-destructive"
          onClick={onRequestDelete}
        >
          {deleting ? <Loader2 className="animate-spin" /> : <Trash2 />}
        </Button>
      </div>
    </div>
  );
}
