import { openUrl } from "$lib/engine.svelte";
import { relaunch } from "@tauri-apps/plugin-process";
import type { Update } from "@tauri-apps/plugin-updater";

const DOWNLOAD_URL = "https://github.com/turlockmike/pob2-core/releases";

export type UpdatePhase = "idle" | "checking" | "available" | "downloading" | "ready" | "error";
/** `self`: the app installs the update. `aur`: pacman does. `nix`: Nix does. `package`: a .deb or .rpm the user downloads. */
export type UpdateMethod = "self" | "aur" | "nix" | "package";

/**
 * App auto-update. Checks once shortly after boot, then only when asked.
 *
 * The download is verified against the public key baked into the build before
 * anything is installed, so a compromised update host cannot ship a payload.
 */
class UpdateStore {
  phase = $state<UpdatePhase>("idle");
  version = $state<string | null>(null);
  notes = $state<string | null>(null);
  error = $state<string | null>(null);
  /** 0-100 while downloading, null when the server sends no length. */
  progress = $state<number | null>(null);
  /** Set when the user closes the banner, so it stays closed for that version. */
  dismissed = $state<string | null>(null);
  /** Linux package installs cannot self-update: the updater only replaces an AppImage. */
  method = $state<UpdateMethod>("self");

  private update: Update | null = null;
  private downloaded = 0;
  private total = 0;

  get showBanner() {
    return (
      (this.phase === "available" || this.phase === "downloading" || this.phase === "ready") &&
      this.version !== this.dismissed
    );
  }

  init() {
    // Disabled intentionally: this pure-Rust `pob2-core` build must never pull
    // upstream LuaJIT `pobredux/pob-redux` installers over the local binary.
    this.method = "package";
    this.phase = "idle";
    this.version = null;
  }

  dismiss() {
    this.dismissed = this.version;
  }

  openReleases() {
    return openUrl(DOWNLOAD_URL);
  }

  /** Local pure-Rust `pob2-core` build — upstream self-updater is disabled. */
  async check(_manual = true) {
    this.phase = "idle";
    this.version = null;
    this.error = null;
  }

  async install() {
    if (!this.update) return;
    this.phase = "downloading";
    this.progress = null;
    this.downloaded = 0;
    this.total = 0;
    try {
      await this.update.downloadAndInstall((event) => {
        if (event.event === "Started") {
          this.total = event.data.contentLength ?? 0;
        } else if (event.event === "Progress") {
          this.downloaded += event.data.chunkLength;
          this.progress = this.total ? Math.round((this.downloaded / this.total) * 100) : null;
        } else if (event.event === "Finished") {
          this.progress = 100;
        }
      });
      this.phase = "ready";
    } catch (e) {
      this.phase = "error";
      this.error = String(e);
    }
  }

  /** Windows' NSIS installer closes the app itself; elsewhere we relaunch. */
  async restart() {
    await relaunch();
  }
}

export const appUpdate = new UpdateStore();
