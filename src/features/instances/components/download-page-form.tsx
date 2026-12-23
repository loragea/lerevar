import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Loader2, Save, X } from "lucide-react";
import { useEffect, useState } from "react";

/**
 * A field for the page where a server's TES3MP can be downloaded. Whoever
 * writes it checks the address, and says what is wrong with it.
 */
export function DownloadPageForm({
  stored,
  saving,
  disabled = saving,
  onWrite,
}: {
  stored: string;
  saving: boolean;
  disabled?: boolean;
  /** An empty page removes the link. */
  onWrite: (page: string) => void;
}) {
  const [draft, setDraft] = useState(stored);
  useEffect(() => setDraft(stored), [stored]);

  return (
    <div className="flex flex-col gap-3">
      <Input
        value={draft}
        type="url"
        spellCheck={false}
        autoCapitalize="none"
        autoCorrect="off"
        placeholder="https://"
        aria-label="TES3MP download page"
        disabled={disabled}
        className="font-mono text-xs"
        onChange={(event) => setDraft(event.target.value)}
      />
      <div className="flex flex-wrap gap-2">
        <Button
          type="button"
          variant="outline"
          className="h-10 flex-1 font-display tracking-[0.15em] uppercase"
          disabled={disabled || draft.trim().length === 0}
          onClick={() => onWrite(draft)}
        >
          {saving ? (
            <Loader2 className="animate-spin" data-icon="inline-start" />
          ) : (
            <Save data-icon="inline-start" />
          )}
          Save link
        </Button>
        <Button
          type="button"
          variant="secondary"
          className="h-10 font-display tracking-[0.15em] uppercase"
          disabled={disabled || stored.length === 0}
          onClick={() => onWrite("")}
        >
          <X data-icon="inline-start" />
          Remove
        </Button>
      </div>
    </div>
  );
}
