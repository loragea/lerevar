import { DownloadPageForm } from "@/features/instances/components/download-page-form";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { toast } from "sonner";

/**
 * The link to where players can download this server's TES3MP. It is kept with
 * the instance, where a co-admin may have set it. Core checks the address and
 * says what is wrong with it.
 */
export function DownloadPageSection({ instanceId }: { instanceId: string }) {
  const [stored, setStored] = useState("");
  // Until the link is read, so that it does not replace what is being typed.
  const [saving, setSaving] = useState(true);

  useEffect(() => {
    invoke<string | null>("get_instance_download_page", { instanceId })
      .then((page) => {
        setStored(page ?? "");
      })
      .catch((error) => toast.error(String(error)))
      .finally(() => setSaving(false));
  }, [instanceId]);

  const write = async (page: string, message: string) => {
    setSaving(true);
    try {
      const saved = await invoke<string | null>("set_instance_download_page", {
        instanceId,
        page,
      });
      setStored(saved ?? "");
      toast.success(message);
    } catch (error) {
      toast.error(String(error));
    } finally {
      setSaving(false);
    }
  };

  return (
    <DownloadPageForm
      stored={stored}
      saving={saving}
      onWrite={(page) =>
        void write(page, page ? "Download page saved" : "Download page removed")
      }
    />
  );
}
