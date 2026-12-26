import {
  coAdminApi,
  keyOf,
  problemOf,
  type ServerPlace,
} from "@/features/co-admin/lib/co-admin-api";
import type {
  AdminUploadProgress,
  AdminUploadStep,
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
  place: ServerPlace;
  archive: ChosenArchive;
  packageName: string;
  /** `chosen` is not sent before the co-admin says so. */
  state: "chosen" | "waiting" | "sending" | "done" | "failed" | "cancelled";
  /** What is being done with it, and how far that is. */
  step?: AdminUploadStep;
  doneBytes: number;
  totalBytes: number;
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
  choose: (place: ServerPlace) => Promise<void>;
  rename: (id: string, packageName: string) => void;
  /** Sends everything chosen for a server, one archive after the other. */
  start: (place: ServerPlace) => void;
  retry: (id: string) => void;
  cancel: (id: string) => void;
  dismiss: (id: string) => void;
  /** Stops and forgets every upload to a host, or to one of its servers. */
  abandon: (hostId: string, address?: string) => void;
};

const NOT_SENT = {
  step: undefined,
  doneBytes: 0,
  totalBytes: 0,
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
          step: payload.step,
          doneBytes: payload.doneBytes,
          totalBytes: payload.totalBytes,
          allSent:
            payload.step === "sending" &&
            payload.doneBytes >= payload.totalBytes,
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
      .upload(next.place, next.id, next.archive.path, next.packageName.trim())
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

  const choose = useCallback(async (place: ServerPlace) => {
    const archives = await coAdminApi.pickArchives();
    setUploads((current) => [
      ...current,
      ...archives.map((archive) => ({
        id: crypto.randomUUID(),
        place,
        archive,
        packageName: archive.packageName,
        state: "chosen" as const,
        ...NOT_SENT,
      })),
    ]);
  }, []);

  const start = useCallback((place: ServerPlace) => {
    setUploads((current) =>
      current.map((upload) =>
        keyOf(upload.place) === keyOf(place) &&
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
      abandon: (hostId: string, address?: string) => {
        const is = ({ place }: CoAdminUpload) =>
          place.hostId === hostId &&
          (address === undefined || place.address === address);
        const current = uploads.find(({ id }) => id === sending.current);
        if (current && is(current)) void coAdminApi.cancelUpload(current.id);
        setUploads((all) => all.filter((upload) => !is(upload)));
      },
    }),
    [uploads, choose, start, update],
  );

  return (
    <UploadContext.Provider value={value}>{children}</UploadContext.Provider>
  );
}

function useUploadContext() {
  const context = useContext(UploadContext);
  if (!context) {
    throw new Error("The uploads must be used within CoAdminUploadProvider");
  }
  return context;
}

/** The uploads to one server. */
export function useCoAdminUploads(place: ServerPlace) {
  const context = useUploadContext();
  const key = keyOf(place);
  const uploads = useMemo(
    () => context.uploads.filter((upload) => keyOf(upload.place) === key),
    [context.uploads, key],
  );
  return { ...context, uploads };
}

/** Stops and forgets every upload to a host, or to one of its servers. */
export const useAbandonUploads = () => useUploadContext().abandon;
