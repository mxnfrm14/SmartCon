<script lang="ts">
  import { onMount } from "svelte";
  import { fly } from "svelte/transition";
  import ConfirmDialog from "./components/ConfirmDialog.svelte";
  import PairingDialog from "./components/PairingDialog.svelte";
  import { t, type MessageKey } from "./i18n";
  import { ipc, onDriverDone } from "./services/ipc";
  import { app } from "./stores/app.svelte";
  import About from "./views/About.svelte";
  import Advanced, { type AdvancedPage } from "./views/Advanced.svelte";
  import Devices from "./views/Devices.svelte";
  import Diagnostics from "./views/Diagnostics.svelte";
  import Main from "./views/Main.svelte";
  import Phones from "./views/Phones.svelte";
  import Preferences from "./views/Preferences.svelte";

  type Page = "main" | "advanced" | AdvancedPage;
  const depth: Record<Page, number> = { main: 0, advanced: 1, phones: 2, devices: 2, preferences: 2, diagnostics: 2, about: 2 };

  let page = $state<Page>("main");
  let direction = $state(1);

  function go(next: Page) {
    direction = depth[next] >= depth[page] ? 1 : -1;
    page = next;
  }

  /** The UAC prompt usually closes the popup; the engine keeps the outcome
   *  and reopens the popup, which shows it on the Diagnostics page. */
  async function showDriverResult() {
    const outcome = await ipc.takeDriverResult();
    if (!outcome) return;
    const key = `driver.${outcome.kind}` as MessageKey;
    const ok = outcome.kind === "installed" || outcome.kind === "rebootRequired" || outcome.kind === "notApplied";
    app.showNotice(outcome.kind === "failed" ? t(key, { code: outcome.code }) : t(key), ok);
    if (page !== "diagnostics") go("diagnostics");
  }

  onMount(() => {
    app.init().then(showDriverResult);
    const unlistenDriver = onDriverDone(showDriverResult);
    const onFocus = () => {
      app.refreshAppearance();
      app.refreshSettings().then(() => app.refreshDevices());
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      if (app.confirmation) {
        app.confirmation.resolve(false);
        return;
      }
      if (page === "main") ipc.hidePopup();
      else go(depth[page] === 2 ? "advanced" : "main");
    };
    window.addEventListener("focus", onFocus);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("keydown", onKey);
      unlistenDriver.then((unlisten) => unlisten());
    };
  });
</script>

<main class="panel">
  {#key page}
    <div class="page" in:fly={{ x: 40 * direction, duration: 160 }}>
      {#if page === "main"}
        <Main onmore={() => go("advanced")} />
      {:else if page === "advanced"}
        <Advanced onback={() => go("main")} onopen={go} />
      {:else if page === "phones"}
        <Phones onback={() => go("advanced")} />
      {:else if page === "devices"}
        <Devices onback={() => go("advanced")} />
      {:else if page === "preferences"}
        <Preferences onback={() => go("advanced")} />
      {:else if page === "diagnostics"}
        <Diagnostics onback={() => go("advanced")} />
      {:else}
        <About onback={() => go("advanced")} />
      {/if}
    </div>
  {/key}

  {#if app.snapshot?.pending && app.snapshot.controlsAvailable}
    <PairingDialog pending={app.snapshot.pending} />
  {/if}
  {#if app.confirmation}
    <ConfirmDialog confirmation={app.confirmation} />
  {/if}

  {#if app.notice}
    <div class="notice" class:ok={app.noticeOk} role="status">{app.notice}</div>
  {/if}
</main>

<style>
  .panel {
    position: relative;
    height: 100%;
    padding: 16px;
    overflow: hidden;
    border-radius: var(--radius);
    border: 1px solid var(--border);
    background: var(--bg-gradient), var(--bg);
  }
  .page {
    height: 100%;
    overflow-y: auto;
    scrollbar-width: thin;
  }
  .notice {
    position: absolute;
    left: 16px;
    right: 16px;
    bottom: 16px;
    padding: 10px 12px;
    border-radius: var(--radius-small);
    background: #3a2430;
    border: 1px solid rgba(240, 62, 62, 0.4);
    font-size: 13px;
    z-index: 20;
  }
  .notice.ok {
    background: #1f3326;
    border-color: rgba(46, 208, 90, 0.4);
  }
</style>
