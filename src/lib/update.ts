export type InstallKind = "app_image" | "deb" | "unmanaged";
export type UpdateStatus = "available" | "downloading" | "waiting_for_password" | "error";

export interface UpdateInfo {
  version: string;
  notes: string | null;
  date: string | null;
  can_install: boolean;
  install_kind: InstallKind;
}

export interface UpdateProgress {
  downloaded: number;
  total: number | null;
}

export interface UpdateSnackbarEntry extends UpdateInfo {
  status: UpdateStatus;
  downloaded: number;
  total: number | null;
  error: string | null;
}

export function updateActionLabel(update: UpdateSnackbarEntry) {
  if (!update.can_install) return "View release";
  return update.install_kind === "deb"
    ? "Update & restart (needs password)"
    : "Update & restart";
}

const DEB_INSTALL_ERROR =
  "The update could not be installed. The password prompt may have been canceled or polkit is unavailable. You can view the release and install it manually.";

export function createUpdateStore() {
  let entry: UpdateSnackbarEntry | null = null;
  const seenVersions = new Set<string>();
  const listeners = new Set<(value: UpdateSnackbarEntry | null) => void>();

  function publish() {
    for (const listener of listeners) listener(entry);
  }

  return {
    subscribe(listener: (value: UpdateSnackbarEntry | null) => void) {
      listeners.add(listener);
      listener(entry);
      return () => listeners.delete(listener);
    },
    found(update: UpdateInfo) {
      if (seenVersions.has(update.version)) return false;
      seenVersions.add(update.version);
      entry = {
        ...update,
        status: "available",
        downloaded: 0,
        total: null,
        error: null,
      };
      publish();
      return true;
    },
    startInstall() {
      if (!entry) return;
      entry = { ...entry, status: "downloading", downloaded: 0, total: null, error: null };
      publish();
    },
    progress(progress: UpdateProgress) {
      if (!entry) return;
      entry = {
        ...entry,
        status: "downloading",
        downloaded: progress.downloaded,
        total: progress.total,
        error: null,
      };
      publish();
    },
    waitingForPassword() {
      if (!entry || entry.install_kind !== "deb") return;
      entry = { ...entry, status: "waiting_for_password", error: null };
      publish();
    },
    failed(message: string) {
      const debInstallFailed = entry?.install_kind === "deb"
        && (entry.status === "waiting_for_password"
          || (entry.status === "error" && !entry.can_install));
      entry = entry
        ? {
            ...entry,
            can_install: debInstallFailed ? false : entry.can_install,
            status: "error",
            error: debInstallFailed ? DEB_INSTALL_ERROR : message,
          }
        : {
            version: "",
            notes: null,
            date: null,
            can_install: false,
            install_kind: "unmanaged",
            status: "error",
            downloaded: 0,
            total: null,
            error: message,
          };
      publish();
    },
    dismiss() {
      entry = null;
      publish();
    },
  };
}

export const updateStore = createUpdateStore();
