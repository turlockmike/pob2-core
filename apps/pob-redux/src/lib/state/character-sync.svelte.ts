import { engine, gggLinkedCharacter, type ReimportOptions } from "$lib/engine.svelte";
import { build } from "$lib/state/build.svelte";
import { confirm } from "$lib/state/confirm.svelte";
import { game } from "$lib/state/game.svelte";
import { CHARS_FRESH_MS, ggg } from "$lib/state/ggg.svelte";
import { m } from "$lib/paraglide/messages";
import { IS_MAIN_WINDOW } from "$lib/window";

const CHECKPOINT = "account update";
const AUTO_SYNC_COOLDOWN_MS = 3 * 60_000;

type Update = { name: string; generation: number; edits: number };

/** Extract candidate character names from a local build title / filename (e.g. "exile - spectre_build.xml"). */
function candidateCharacterNames(name: string, file: string | null): string[] {
  const out: string[] = [];
  const push = (raw: string | null | undefined) => {
    const s = (raw ?? "").trim();
    if (!s) return;
    out.push(s);
    const dash = s.lastIndexOf(" - ");
    if (dash !== -1) {
      const tail = s.slice(dash + 3).trim();
      if (tail) out.push(tail);
    }
  };
  push(name);
  if (file) {
    const base = file.split(/[\\/]/).pop()?.replace(/\.xml$/i, "");
    push(base);
  }
  return [...new Set(out)];
}

class CharacterSync {
  options = $state<ReimportOptions>({ tree: true, gear: true, deleteJewels: true, deleteEquipment: true, deleteSkills: true, ignoreWeaponSwap: false });
  busy = $state(false);
  private last = $state<Update | null>(null);
  private autoSyncedKey = "";
  private autoSyncedAt = 0;
  private initialized = false;

  get available(): boolean {
    return build.info?.characterLinked === true && ggg.account !== null;
  }

  /** The last update, while the same build is open and Undo can still restore it. */
  get done(): Update | null {
    const l = this.last;
    return l && build.info?.generation === l.generation ? l : null;
  }

  /** Wire automatic local-file reload + local character recognition & auto-sync (idempotent). */
  init() {
    if (this.initialized || !IS_MAIN_WINDOW) return;
    this.initialized = true;
    build.onLoaded(() => {
      void this.maybeAutoSync();
    });
    if (typeof window !== "undefined") {
      window.addEventListener("focus", () => {
        void build.refreshIfLocalFileChanged().then((reloaded) => {
          if (!reloaded) void this.maybeAutoSync(false);
        });
      });
    }
  }

  /**
   * If a locally loaded build matches a character on the signed-in PoE account
   * (either via saved `<Import>` metadata or matching filename like `account - char.xml`),
   * link it automatically and refresh live gear/tree without clobbering unsaved edits.
   */
  async maybeAutoSync(forceFresh = true) {
    if (!IS_MAIN_WINDOW || this.busy || build.busy > 0 || build.blank) return;
    const info = build.info;
    if (!info) return;

    if (!ggg.account) {
      await ggg.sync();
    }
    if (!ggg.account) return;

    // 1. Recognize locally loaded character builds (even if XML has no <Import> tag yet)
    if (!info.characterLinked) {
      const realm = "pc";
      try {
        await ggg.listCharacters(game.current, realm, CHARS_FRESH_MS);
      } catch {
        return;
      }
      const list = ggg.characters(game.current, realm);
      if (!list || list.rows.length === 0) return;
      const candidates = candidateCharacterNames(info.name, info.file ?? null).map((s) => s.toLowerCase());
      const matched = list.rows.find((r) => candidates.includes(r.name.toLowerCase()));
      if (!matched) return;
      // Still the same build?
      if (build.info?.generation !== info.generation) return;
      await build.run(() => engine.linkCharacter(matched.name, realm), { user: false });
    }

    const linkedInfo = build.info;
    if (!linkedInfo?.characterLinked || linkedInfo.unsaved) return;

    // 2. Throttle auto-sync per build/file so focus events don't spam GGG API
    const syncKey = `${linkedInfo.file ?? linkedInfo.name}:${linkedInfo.linkedCharacterName ?? ""}`;
    if (!forceFresh && this.autoSyncedKey === syncKey && Date.now() - this.autoSyncedAt < AUTO_SYNC_COOLDOWN_MS) {
      return;
    }
    if (forceFresh && this.autoSyncedKey === syncKey && Date.now() - this.autoSyncedAt < 30_000) {
      return;
    }

    this.autoSyncedKey = syncKey;
    this.autoSyncedAt = Date.now();
    await this.syncFromAccount(true);
  }

  private async syncFromAccount(silentAuto: boolean) {
    if (!this.available || this.busy || build.busy > 0) return;
    if (!this.options.tree && !this.options.gear) return;
    const startGen = build.info?.generation;
    const localFile = build.info?.file ?? null;

    this.busy = true;
    try {
      const { name, data } = await gggLinkedCharacter();
      if (build.info?.generation !== startGen) return;
      await engine.checkpoint(CHECKPOINT);
      const info = await build.run(() => engine.importCharacterInto({ data, ...this.options }), {
        user: !silentAuto,
        label: `Sync ${name}`,
      });
      if (info) {
        this.last = { name, generation: info.generation, edits: build.userEdits };
        // Persist updated gear/tree + <Import> tag back to the local .xml file automatically!
        if (localFile && info.file === localFile) {
          const saved = await build.run(() => engine.saveBuildFile(localFile), { user: false });
          if (saved) await build.recordSaved(saved);
        }
        build.say(m.import_reimported({ name }));
      }
    } catch (e) {
      if (!silentAuto) {
        build.error = String(e);
        await ggg.sync();
      }
    } finally {
      this.busy = false;
    }
  }

  async update() {
    if (!this.available || this.busy || build.busy > 0) return;
    if (!this.options.tree && !this.options.gear) return;
    if (build.info?.unsaved) {
      const ok = await confirm.ask({
        title: m.import_sync_unsaved_title(),
        message: m.import_sync_unsaved_message(),
        ok: m.import_sync_unsaved_ok(),
        cancel: m.import_sync_unsaved_cancel(),
      });
      if (!ok) return;
    }
    await this.syncFromAccount(false);
  }

  async undo() {
    const l = this.done;
    if (!l || build.busy > 0) return;
    if (build.userEdits > l.edits) {
      const ok = await confirm.ask({
        title: m.import_sync_undo_title(),
        message: m.import_sync_undo_message(),
        ok: m.import_sync_undo(),
        cancel: m.import_sync_undo_cancel(),
      });
      if (!ok) return;
    }
    if (await build.run(() => engine.rollback(CHECKPOINT))) {
      this.last = null;
      build.say(m.import_sync_undone({ name: l.name }));
    }
  }
}

export const characterSync = new CharacterSync();
