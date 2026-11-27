<script lang="ts">
  // USB and driver diagnostics (advanced only: the COM port and driver details
  // never appear in the main panel). The verdict comes from the engine
  // (engine/src/diagnostics.rs); this view only shows it and offers actions.
  import { onMount } from "svelte";
  import Icon from "../components/Icon.svelte";
  import SubHeader from "../components/SubHeader.svelte";
  import { t, type MessageKey } from "../i18n";
  import { ipc, type DiagnosticsView, type Verdict } from "../services/ipc";
  import { app } from "../stores/app.svelte";

  let { onback }: { onback: () => void } = $props();

  let view = $state<DiagnosticsView | null>(null);
  let loading = $state(true);
  let failed = $state(false);

  const verdict = $derived(view?.report.verdict ?? null);
  const device = $derived(view?.report.device ?? null);
  const others = $derived(view ? view.report.devices.length - (device ? 1 : 0) : 0);
  const tone = $derived(verdict ? toneOf(verdict) : "neutral");

  function toneOf(v: Verdict): "ok" | "warn" | "error" {
    if (v.kind === "inUseBySmartCon" || v.kind === "portAvailable") return "ok";
    if (v.kind === "portBusy" || v.kind === "notDetected") return "warn";
    return "error";
  }

  function hint(v: Verdict): string {
    const key = `diag.verdict.${v.kind}Hint` as MessageKey;
    return v.kind === "driverError" ? t(key, { code: v.code }) : t(key);
  }

  async function refresh() {
    loading = true;
    try {
      view = await ipc.getDiagnostics();
      failed = false;
    } catch {
      failed = true;
    } finally {
      loading = false;
    }
  }

  async function copy() {
    if (!view) return;
    try {
      await navigator.clipboard.writeText(view.text);
      app.showNotice(t("diag.copied"), true);
    } catch {
      app.showNotice(t("diag.copyFailed"));
    }
  }

  async function installDriver() {
    if (!(await app.confirm(t("diag.installConfirm"), t("diag.installDriver")))) return;
    await app.run(ipc.installDriver);
    await refresh();
  }

  async function getDriver() {
    if (await app.confirm(t("diag.getDriverConfirm"), t("diag.open"))) await app.run(ipc.openDriverPage);
  }

  onMount(refresh);
</script>

<SubHeader title={t("advanced.diagnostics")} {onback} />

{#if !view && loading}
  <p class="hint">{t("diag.checking")}</p>
{:else if !view || !verdict}
  <p class="hint warn">{t("diag.unavailable")}</p>
{:else}
  <section class="verdict {tone}" aria-live="polite">
    <span class="dot"></span>
    <div>
      <h2>{t(`diag.verdict.${verdict.kind}` as MessageKey)}</h2>
      <p>{hint(verdict)}</p>
    </div>
  </section>

  {#if view.driverInstalling}
    <p class="hint">{t("diag.installing")}</p>
  {:else if verdict.kind === "driverMissing"}
    <div class="actions">
      {#if view.driverBundled}
        <button class="button primary" onclick={installDriver}>{t("diag.installDriver")}</button>
      {:else}
        <button class="button primary" onclick={getDriver}>
          {t("diag.getDriver")} <Icon name="external" size={16} />
        </button>
      {/if}
    </div>
  {:else if verdict.kind === "driverDisabled" || verdict.kind === "driverError"}
    <div class="actions">
      <button class="button" onclick={() => app.run(ipc.openDeviceManager)}>
        {t("diag.deviceManager")} <Icon name="external" size={16} />
      </button>
    </div>
  {/if}

  {#if device}
    <h3>{t("diag.details")}</h3>
    <dl>
      {#if device.name}<dt>{t("diag.deviceName")}</dt><dd>{device.name}</dd>{/if}
      {#if device.port}<dt>{t("diag.port")}</dt><dd>{device.port}</dd>{/if}
      {#if device.driverProvider || device.driverVersion}
        <dt>{t("diag.driver")}</dt>
        <dd>{[device.driverProvider, device.driverVersion].filter(Boolean).join(" ")}</dd>
      {/if}
      {#if device.problem !== null}<dt>{t("diag.problem")}</dt><dd>{device.problem}</dd>{/if}
      <dt>USB</dt><dd class="mono">{device.instanceId}</dd>
    </dl>
  {/if}
  {#if others > 0}
    <p class="hint">{t("diag.otherDevices", { count: others })}</p>
  {/if}
{/if}

{#if failed && view}
  <p class="hint warn">{t("diag.unavailable")}</p>
{/if}

<div class="tools">
  <button class="button small" disabled={loading} onclick={refresh}>
    <Icon name="refresh" size={16} />
    {t("diag.refresh")}
  </button>
  <button class="button small" disabled={!view} onclick={copy}>
    <Icon name="copy" size={16} />
    {t("diag.copy")}
  </button>
  <button class="button small" onclick={() => app.run(ipc.openLogFolder)}>
    <Icon name="folder" size={16} />
    {t("diag.logs")}
  </button>
</div>

<style>
  .verdict {
    display: flex;
    gap: 12px;
    padding: 14px;
    border-radius: var(--radius);
    background: var(--surface);
    border: 1px solid var(--border);
  }
  .verdict h2 {
    margin: 0;
    font-size: 15px;
    font-weight: 600;
  }
  .verdict p {
    margin: 4px 0 0;
    font-size: 13px;
    line-height: 1.4;
    color: var(--text-secondary);
  }
  .dot {
    flex: none;
    width: 10px;
    height: 10px;
    margin-top: 5px;
    border-radius: 50%;
    background: var(--text-secondary);
  }
  .ok .dot {
    background: var(--ok);
  }
  .warn .dot {
    background: var(--warn);
  }
  .error .dot {
    background: var(--danger);
  }
  .actions {
    display: flex;
    gap: 8px;
    margin-top: 10px;
  }
  .actions .button {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  h3 {
    margin: 16px 4px 6px;
    font-size: 13px;
    font-weight: 600;
    color: var(--text-secondary);
  }
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 6px 12px;
    margin: 0;
    padding: 12px 14px;
    border-radius: var(--radius);
    background: var(--surface);
    border: 1px solid var(--border);
    font-size: 13px;
  }
  dt {
    color: var(--text-secondary);
  }
  dd {
    margin: 0;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .mono {
    font-family: ui-monospace, Consolas, monospace;
    font-size: 12px;
  }
  .hint {
    color: var(--text-secondary);
    padding: 0 4px;
    line-height: 1.4;
  }
  .hint.warn {
    color: var(--warn);
  }
  .tools {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-top: 14px;
  }
  .tools .button {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
</style>
