import { coAdminApi, problemOf } from "@/features/co-admin/lib/co-admin-api";
import type {
  AdminUploadProgress,
  ChosenArchive,
  StagedPackage,
} from "@/types";
import { listen } from "@tauri-apps/api/event";
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";

export type CoAdminUpload = {
  id: string;
  hostId: string;
  archive: ChosenArchive;
  packageName: string;
  /** `chosen` is not sent before the co-admin says so. */
  state: "chosen" | "waiting" | "sending" | "done" | "failed" | "cancelled";
  sentBytes: number;
  /** The host has all of it, so that it can no longer be called off. */
  allSent?: boolean;
  /** It failed, and the host may have staged it all the same. */
  endUnknown?: boolean;
  /** What the host made of it. */
  staged?: StagedPackage;
  problem?: string;
};

type UploadContextValue = {
  uploads: CoAdminUpload[];
  choose: (hostId: string) => Promise<void>;
  rename: (id: string, packageName: string) => void;
  /** Sends everything chosen for a host, one archive after the other. */
  start: (hostId: string) => void;
  retry: (id: string) => void;
  cancel: (id: string) => void;
  dismiss: (id: string) => void;
  /** Stops and forgets every upload to a host. */
  abandon: (hostId: string) => void;
};

const NOT_SENT = {
  sentBytes: 0,
  allSent: false,
  endUnknown: false,
  problem: undefined,
};

const UploadContext = createContext<UploadContextValue | null>(null);

/**
 * The uploads of all hosts. It sits above the pages, so that an upload goes on
 * while the co-admin looks at something else.
 */
export function CoAdminUploadProvider({ children }: { children: ReactNode }) {
  const [uploads, setUploads] = useState<CoAdminUpload[]>([]);
  const sending = useRef<string | null>(null);

  const update = useCallback((id: string, change: Partial<CoAdminUpload>) => {
    setUploads((current) =>
      current.map((upload) =>
        upload.id === id ? { ...upload, ...change } : upload,
      ),
    );
  }, []);

  useEffect(() => {
    const unlisten = listen<AdminUploadProgress>(
      "co-admin-upload",
      ({ payload }) =>
        update(payload.uploadId, {
          sentBytes: payload.sentBytes,
          allSent: payload.sentBytes >= payload.totalBytes,
        }),
    );
    return () => {
      void unlisten.then((stop) => stop());
    };
  }, [update]);

  useEffect(() => {
    if (sending.current) return;
    const next = uploads.find((upload) => upload.state === "waiting");
    if (!next) return;

    sending.current = next.id;
    update(next.id, { state: "sending", ...NOT_SENT });
    coAdminApi
      .upload(next.hostId, next.id, next.archive.path, next.packageName.trim())
      .then((staged) => ({ state: "done" as const, staged }))
      .catch((error) => {
        const { kind, message } = problemOf(error);
        return kind === "cancelled"
          ? { state: "cancelled" as const }
          : {
              state: "failed" as const,
              problem: message,
              endUnknown: kind === "noAnswer",
            };
      })
      .then((result) => {
        // Before the update, whose render looks for the next one to send.
        sending.current = null;
        update(next.id, result);
      });
  }, [uploads, update]);

  const choose = useCallback(async (hostId: string) => {
    const archives = await coAdminApi.pickArchives();
    setUploads((current) => [
      ...current,
      ...archives.map((archive) => ({
        id: crypto.randomUUID(),
        hostId,
        archive,
        packageName: archive.packageName,
        state: "chosen" as const,
        sentBytes: 0,
      })),
    ]);
  }, []);

  const start = useCallback((hostId: string) => {
    setUploads((current) =>
      current.map((upload) =>
        upload.hostId === hostId &&
        upload.state === "chosen" &&
        !upload.archive.problem
          ? { ...upload, state: "waiting" }
          : upload,
      ),
    );
  }, []);

  const value = useMemo(
    () => ({
      uploads,
      choose,
      rename: (id: string, packageName: string) => update(id, { packageName }),
      start,
      retry: (id: string) => update(id, { state: "waiting", ...NOT_SENT }),
      cancel: (id: string) => {
        if (sending.current === id) {
          void coAdminApi.cancelUpload(id);
        } else {
          update(id, { state: "cancelled" });
        }
      },
      dismiss: (id: string) =>
        setUploads((current) => current.filter((upload) => upload.id !== id)),
      abandon: (hostId: string) => {
        const current = uploads.find(({ id }) => id === sending.current);
        if (current?.hostId === hostId) {
          void coAdminApi.cancelUpload(current.id);
        }
        setUploads((all) => all.filter((upload) => upload.hostId !== hostId));
      },
    }),
    [uploads, choose, start, update],
  );

  return (
    <UploadContext.Provider value={value}>{children}</UploadContext.Provider>
  );
}

/** The uploads to one host. */
export function useCoAdminUploads(hostId: string) {
  const context = useContext(UploadContext);
  if (!context) {
    throw new Error(
      "useCoAdminUploads must be used within CoAdminUploadProvider",
    );
  }
  const uploads = useMemo(
    () => context.uploads.filter((upload) => upload.hostId === hostId),
    [context.uploads, hostId],
  );
  return { ...context, uploads, abandon: () => context.abandon(hostId) };
}
