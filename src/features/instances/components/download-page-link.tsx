import { Button } from "@/components/ui/button";
import { openUrl } from "@tauri-apps/plugin-opener";
import { ExternalLink } from "lucide-react";
import { toast } from "sonner";

/**
 * The page a server's owner links to for their TES3MP.
 *
 * Core lets only an `https` address through, but where it leads is the host's
 * choice, and a host may be hijacked. So the player sees the whole address,
 * reads that nobody checked it, and opens it by hand. Lerevar downloads
 * nothing from it.
 */
export function DownloadPageLink({
  page,
  besidePicker = false,
}: {
  page: string;
  /** The player can choose the download right here, in the runtime picker. */
  besidePicker?: boolean;
}) {
  const open = async () => {
    try {
      await openUrl(page);
    } catch (error) {
      toast.error(String(error));
    }
  };

  return (
    <div className="flex flex-col gap-2 rounded-lg border border-border/50 bg-background/30 p-3 text-left">
      <p className="font-serif text-sm leading-relaxed text-foreground/80">
        The server's owner links to this page for their TES3MP. Lerevar has not
        checked it, so make sure it is what you want before you run anything
        from it.
        {besidePicker
          ? " Once you have the file, set the source to “Archive file” and choose it."
          : null}
      </p>
      <p className="font-mono text-xs break-all text-foreground/70">{page}</p>
      <Button
        type="button"
        variant="outline"
        className="h-10 w-full"
        onClick={() => void open()}
      >
        <ExternalLink data-icon="inline-start" />
        Open in your browser
      </Button>
    </div>
  );
}
