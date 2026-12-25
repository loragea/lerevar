import { Button } from "@/components/ui/button";
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { CO_ADMIN_TEXT_CLASS } from "@/features/co-admin/components/co-admin-ui";
import { CopyAddressButton } from "@/features/co-admin/components/copy-address";
import { webAddress } from "@/features/co-admin/lib/script-words";
import { openUrl } from "@tauri-apps/plugin-opener";
import { ChevronRight, ExternalLink, Loader2 } from "lucide-react";
import type { ReactNode } from "react";
import { toast } from "sonner";

export const QUIET_TEXT_CLASS = "font-serif text-sm text-foreground/65";

/**
 * An address that a host sent. It is shown in full and opens on a click, in the browser.
 * Anything but the address of a web page is only shown.
 */
export function WebAddress({ address }: { address: string }) {
  const page = webAddress(address);
  if (!page) {
    return (
      <span className="font-mono text-xs break-all text-foreground/70">
        {address}
      </span>
    );
  }
  const open = async () => {
    try {
      await openUrl(page);
    } catch (error) {
      toast.error(String(error));
    }
  };
  return (
    <button
      type="button"
      title="Opens in your browser"
      className="inline text-left font-mono text-xs break-all text-foreground/70 underline underline-offset-4 hover:text-accent"
      onClick={() => void open()}
    >
      {page}
      <ExternalLink className="ml-1.5 inline size-3 align-baseline" />
    </button>
  );
}

/** A line that only the owner of the host can run. */
export function LineForTheOwner({ line }: { line: string }) {
  return (
    <div className="flex flex-wrap items-center gap-2 rounded-lg border border-border/50 bg-background/30 px-3 py-2">
      <code className="min-w-0 flex-1 basis-60 font-mono text-sm wrap-anywhere text-foreground/85 select-text">
        {line}
      </code>
      <CopyAddressButton address={line} label="Copy the line" />
    </div>
  );
}

/** Something to open, for what most people do not need. */
export function Fold({
  title,
  defaultOpen,
  children,
}: {
  title: string;
  defaultOpen?: boolean;
  children: ReactNode;
}) {
  return (
    <Collapsible defaultOpen={defaultOpen}>
      <CollapsibleTrigger className="group flex w-full items-center gap-2 text-left font-serif text-base text-foreground/80 hover:text-accent">
        <ChevronRight className="size-4 shrink-0 transition-transform group-data-[state=open]:rotate-90" />
        <span className="min-w-0 break-words">{title}</span>
      </CollapsibleTrigger>
      <CollapsibleContent className="flex flex-col gap-3 pt-3 pl-6">
        {children}
      </CollapsibleContent>
    </Collapsible>
  );
}

/** What the text of a program is shown in, as it came. */
export function ProgramText({ children }: { children: string }) {
  return (
    <pre className="max-h-48 overflow-y-auto rounded-lg border border-border/50 bg-background/40 px-3 py-2 text-left font-mono text-xs break-words whitespace-pre-wrap text-foreground/80">
      {children}
    </pre>
  );
}

export function Waiting({ children }: { children: ReactNode }) {
  return (
    <p className={`flex items-center gap-2 ${CO_ADMIN_TEXT_CLASS}`}>
      <Loader2 className="size-4 shrink-0 animate-spin" />
      {children}
    </p>
  );
}

/** Something that could not be read, with the way to try again. */
export function NotRead({
  message,
  onRetry,
}: {
  message: string;
  onRetry: () => void;
}) {
  return (
    <div className="flex flex-col gap-2 text-left">
      <p className={`break-words ${CO_ADMIN_TEXT_CLASS}`}>{message}</p>
      <Button variant="outline" className="w-fit" onClick={onRetry}>
        Try again
      </Button>
    </div>
  );
}

/** A large dialog. What is in it scrolls, and its foot stays where it is. */
export function ScriptDialog({
  title,
  description,
  foot,
  children,
  onClose,
}: {
  title: string;
  description: ReactNode;
  foot: ReactNode;
  children: ReactNode;
  onClose: () => void;
}) {
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
    >
      <DialogContent
        className="flex max-h-[calc(100dvh-3rem)] flex-col gap-0 p-0 text-left sm:max-w-2xl"
        onOpenAutoFocus={(event) => {
          // The first thing in it can be a link at its very end.
          const dialog = event.currentTarget as HTMLElement;
          if (!dialog.contains(document.activeElement)) dialog.focus();
          event.preventDefault();
        }}
      >
        <DialogHeader className="border-b border-border/50 p-4 pr-12">
          <DialogTitle className="font-display text-xl leading-tight tracking-[0.06em] break-words">
            {title}
          </DialogTitle>
          <DialogDescription className="font-serif text-base leading-relaxed">
            {description}
          </DialogDescription>
        </DialogHeader>
        {/* What takes the place of something else in the dialog begins at its top. */}
        <div
          key={title}
          className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto p-4"
        >
          {children}
        </div>
        <div className="flex flex-wrap items-center justify-end gap-2 border-t border-border/50 p-3">
          {foot}
        </div>
      </DialogContent>
    </Dialog>
  );
}
