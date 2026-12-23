import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { useConfig } from "@/features/config/context/config-context-provider";
import { invoke } from "@tauri-apps/api/core";
import { useState } from "react";
import { toast } from "sonner";

export function ServerPasswordSection() {
  const config = useConfig();
  const [busy, setBusy] = useState(false);

  const setRequired = async (required: boolean) => {
    setBusy(true);
    try {
      await invoke("set_allow_servers_without_password", { allow: !required });
    } catch (error) {
      toast.error(String(error));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="space-y-4">
      <h2 className="font-display text-lg tracking-[0.15em] text-accent uppercase">
        Server password
      </h2>
      <div className="flex items-start justify-between gap-4 rounded-lg border border-border/50 bg-background/30 px-3 py-3">
        <div className="space-y-1">
          <Label
            htmlFor="require-server-password"
            className="font-display text-sm tracking-[0.08em] text-foreground"
          >
            Require a password on every server
          </Label>
          <p className="font-serif text-sm leading-relaxed text-foreground/70">
            Lerevar then creates and hosts no server without one. Anyone who
            finds a server without a password can join it.
          </p>
        </div>
        <Switch
          id="require-server-password"
          checked={!config?.allowServersWithoutPassword}
          disabled={busy || !config}
          onCheckedChange={(checked) => void setRequired(checked)}
        />
      </div>
    </section>
  );
}
