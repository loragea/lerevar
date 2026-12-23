import { invoke } from "@tauri-apps/api/core";

const MORROWIND_ESM_SUFFIX = /[/\\]Morrowind\.esm$/i;

/**
 * Has the player point at their `Morrowind.esm` and answers with the
 * `Data Files` folder it is in, or with what to tell them instead.
 */
export async function pickMorrowindDataFiles(): Promise<
  { folder: string } | { error: string }
> {
  let path: string;
  try {
    path = await invoke<string>("open_esm_file_picker");
  } catch {
    return { error: "No file selected." };
  }
  if (!MORROWIND_ESM_SUFFIX.test(path)) {
    return { error: "That file is not Morrowind.esm." };
  }
  return { folder: path.replace(MORROWIND_ESM_SUFFIX, "") };
}

/**
 * Has the player choose another copy of the game and puts it in place.
 * Answers with what to tell them when that did not work.
 */
export async function chooseMorrowindCopy(): Promise<string | null> {
  const picked = await pickMorrowindDataFiles();
  if ("error" in picked) return picked.error;
  try {
    await invoke<void>("set_morrowind_data_files", {
      morrowindDataFiles: picked.folder,
    });
    return null;
  } catch (err) {
    return String(err);
  }
}
