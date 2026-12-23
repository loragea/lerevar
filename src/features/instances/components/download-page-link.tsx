import { Button } from "@/components/ui/button";
import { openUrl } from "@tauri-apps/plugin-opener";
import { ExternalLink } from "lucide-react";
import { toast } from "sonner";

/**
 * Opens the page a server's owner links to for their TES3MP.
 *
 * Core lets only an `https` address through, but where it leads is the host's
 * choice, and a host may be hijacked. So whoever places this button also shows
 * the whole address and says that nobody checked it. The page opens on a click
 * and at no other time, and Lerevar downloads nothing from it.
 */
export function OpenDownloadPageButton({ page }: { page: string }) {
  const open = async () => {
    try {
      await openUrl(page);
    } catch (error) {
      toast.error(String(error));
    }
  };

  return (
    <Button
      type="button"
      variant="outline"
      className="h-10 w-full"
      onClick={() => void open()}
    >
      <ExternalLink data-icon="inline-start" />
      Open the page in your browser
    </Button>
  );
}

/** The page, beside the runtime picker where its download can be chosen. */
export function DownloadPageLink({ page }: { page: string }) {
  return (
    <div className="flex flex-col gap-2 rounded-lg border border-border/50 bg-background/30 p-3 text-left">
      <p className="font-serif text-sm leading-relaxed text-foreground/80">
        The server's owner links to this page to download their TES3MP from.
        Lerevar has not checked it, so make sure it is what you want before you
        use a file from it. To use one, set the source to “Archive file” and
        choose it.
      </p>
      <p className="font-mono text-xs break-all text-foreground/70">{page}</p>
      <OpenDownloadPageButton page={page} />
    </div>
  );
}
