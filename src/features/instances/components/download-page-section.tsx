import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import type { InstanceConfig } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { Loader2, Save, X } from "lucide-react";
import { useState } from "react";
import { toast } from "sonner";

/**
 * The owner's link to where players can download this server's TES3MP. Core
 * checks the address and says what is wrong with it.
 */
export function DownloadPageSection({
  instance,
}: {
  instance: InstanceConfig;
}) {
  const stored = instance.tes3mpDownloadPage ?? "";
  const [draft, setDraft] = useState(stored);
  const [saving, setSaving] = useState(false);

  const write = async (page: string | null, message: string) => {
    setSaving(true);
    try {
      const saved = await invoke<string | null>("set_instance_download_page", {
        instanceId: instance.id,
        page,
      });
      setDraft(saved ?? "");
      toast.success(message);
    } catch (error) {
      toast.error(String(error));
    } finally {
      setSaving(false);
    }
  };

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
        disabled={saving}
        className="font-mono text-xs"
        onChange={(event) => setDraft(event.target.value)}
      />
      <div className="flex flex-wrap gap-2">
        <Button
          type="button"
          variant="outline"
          className="h-10 flex-1 font-display tracking-[0.15em] uppercase"
          disabled={
            saving || draft.trim().length === 0 || draft.trim() === stored
          }
          onClick={() => void write(draft, "Download page saved")}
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
          disabled={saving || stored.length === 0}
          onClick={() => void write(null, "Download page removed")}
        >
          <X data-icon="inline-start" />
          Remove
        </Button>
      </div>
    </div>
  );
}
