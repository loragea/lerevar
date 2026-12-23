import type {
  AdminProblem,
  ChosenArchive,
  EditedServer,
  FoundAddress,
  LoadOrderEdit,
  ManagedServer,
  SavedHost,
  StagedPackage,
} from "@/types";
import { invoke } from "@tauri-apps/api/core";

/**
 * What the co-admin page asks the backend for. A host is named by the id it is
 * saved under. The backend adds the address and the token, which never come
 * back here.
 */
export const coAdminApi = {
  hosts: () => invoke<SavedHost[]>("list_co_admin_hosts"),
  findHost: (host: string, port: number) =>
    invoke<FoundAddress>("find_co_admin_host", { host, port }),
  addHost: ({ address, lookedFor }: FoundAddress, token: string) =>
    invoke<string>("add_co_admin_host", { address, lookedFor, token }),
  forgetHost: (hostId: string) =>
    invoke<void>("forget_co_admin_host", { hostId }),
  server: (hostId: string) =>
    invoke<ManagedServer>("get_co_admin_server", { hostId }),
  edit: (hostId: string, seen: string, edit: LoadOrderEdit) =>
    invoke<EditedServer>("edit_co_admin_load_order", { hostId, seen, edit }),
  removePackage: (hostId: string, name: string) =>
    invoke<ManagedServer>("remove_co_admin_package", { hostId, package: name }),
  apply: (hostId: string, seen: string) =>
    invoke<ManagedServer>("apply_co_admin_changes", { hostId, seen }),
  discard: (hostId: string, seen: string) =>
    invoke<ManagedServer>("discard_co_admin_changes", { hostId, seen }),
  restart: (hostId: string) =>
    invoke<ManagedServer>("restart_co_admin_game_server", { hostId }),
  setDownloadPage: (hostId: string, page: string) =>
    invoke<ManagedServer>("set_co_admin_download_page", { hostId, page }),
  pickArchives: () => invoke<ChosenArchive[]>("pick_co_admin_archives"),
  upload: (
    hostId: string,
    uploadId: string,
    path: string,
    packageName: string,
  ) =>
    invoke<StagedPackage>("upload_co_admin_archive", {
      hostId,
      uploadId,
      path,
      packageName,
    }),
  cancelUpload: (uploadId: string) =>
    invoke<void>("cancel_co_admin_upload", { uploadId }),
};

/** What went wrong, from whatever a command failed with. */
export function problemOf(error: unknown): AdminProblem {
  if (typeof error === "object" && error !== null && "kind" in error) {
    return error as AdminProblem;
  }
  return { kind: "local", message: String(error) };
}
