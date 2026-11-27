<script lang="ts">
  import DevicePicker from "../components/DevicePicker.svelte";
  import Icon, { type IconName } from "../components/Icon.svelte";
  import StatusCard from "../components/StatusCard.svelte";
  import Toggle from "../components/Toggle.svelte";
  import { t } from "../i18n";
  import { ipc } from "../services/ipc";
  import { app } from "../stores/app.svelte";

  let { onmore }: { onmore: () => void } = $props();

  const snapshot = $derived(app.snapshot);
  const settings = $derived(app.settings);
  const running = $derived(snapshot ? !["stopped", "error"].includes(snapshot.state) : false);
  const canStop = $derived(running || snapshot?.state === "error");
  // Ducking status for the running bridge (Python's audio status line).
  // Settings changes apply live, so the status follows the toggle.
  const ducking = $derived(snapshot?.ducking ?? null);
  const duckingHint = $derived(ducking && ducking !== "unavailable" ? t(`ducking.${ducking}`) : undefined);
</script>

<header class="top">
  <span class="logo"><Icon name="wave" size={26} /></span>
  <h1>{t("app.name")}</h1>
  <button class="icon-button" aria-label={t("app.settings")} title={t("app.settings")} onclick={onmore}>
    <Icon name="gear" />
  </button>
</header>

{#if snapshot}
  <StatusCard {snapshot} />
{/if}

{#if settings}
  <section class="audio">
    <h2><Icon name="speaker" /> {t("audio.title")}</h2>
    <div class="field">
      <span class="label"><Icon name="speaker" size={18} />{t("audio.output")}</span>
      <DevicePicker
        label={t("audio.output")}
        value={settings.output}
        options={app.devices.outputs}
        onchange={(output) => app.update({ output })}
      />
    </div>
    <div class="field">
      <span class="label"><Icon name="mic" size={18} />{t("audio.microphone")}</span>
      {#if settings.noMic}
        <span class="listen-only">{t("audio.listenOnly")}</span>
      {:else}
        <DevicePicker
          label={t("audio.microphone")}
          value={settings.microphone}
          options={app.devices.inputs}
          onchange={(microphone) => app.update({ microphone })}
        />
      {/if}
    </div>
  </section>

  <section class="toggles">
    {#snippet row(icon: IconName, label: string, checked: boolean, onchange: (v: boolean) => void, disabled = false, title?: string)}
      <div class="toggle-row" {title}>
        <Icon name={icon} size={18} />
        <span>{label}</span>
        <Toggle {checked} {label} {disabled} {title} {onchange} />
      </div>
    {/snippet}
    {@render row(
      "windows",
      t("toggle.startWithWindows"),
      settings.startWithWindows,
      (v) => app.setStartWithWindows(v),
      settings.startWithWindowsLocked,
      settings.startWithWindowsLocked ? t("toggle.startWithWindowsLocked") : undefined,
    )}
    {@render row("link", t("toggle.autoBridge"), settings.autoBridge, (autoBridge) => app.update({ autoBridge }))}
    {@render row(
      "wave",
      t("toggle.ducking"),
      settings.windowsDucking,
      (windowsDucking) => app.update({ windowsDucking }),
      false,
      duckingHint,
    )}
    {#if ducking === "unavailable"}
      <p class="warning">{t("ducking.unavailable")}</p>
    {/if}
  </section>
{/if}

<div class="actions">
  <button class="action primary" disabled={running} onclick={() => app.run(ipc.startBridge)}>
    <Icon name="play" size={22} />{t("action.start")}
  </button>
  <button class="action" disabled={!canStop} onclick={() => app.run(ipc.stopBridge)}>
    <Icon name="stop" size={22} />{t("action.stop")}
  </button>
  <button class="action" onclick={() => app.run(ipc.hidePopup)}>
    <Icon name="hide" size={22} />{t("action.hide")}
  </button>
</div>

<button class="more" onclick={onmore}>
  <Icon name="info" />
  <span>{t("action.more")}</span>
  <Icon name="chevron" size={18} />
</button>

<style>
  .top {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-bottom: 12px;
  }
  .logo {
    display: grid;
    color: var(--accent);
  }
  h1 {
    flex: 1;
    margin: 0;
    font-size: 19px;
    font-weight: 600;
  }
  .icon-button {
    display: grid;
    place-items: center;
    width: 36px;
    height: 36px;
    border: 1px solid var(--border);
    border-radius: var(--radius-small);
    background: var(--surface);
  }
  .icon-button:hover {
    background: var(--surface-hover);
  }

  section {
    padding: 12px 2px;
  }
  .audio {
    display: flex;
    flex-direction: column;
    gap: 8px;
    border-bottom: 1px solid var(--border);
  }
  h2 {
    display: flex;
    align-items: center;
    gap: 10px;
    margin: 0 0 2px;
    font-size: 14.5px;
    font-weight: 600;
  }
  .field {
    display: grid;
    grid-template-columns: 128px 1fr;
    align-items: center;
    gap: 8px;
  }
  .label {
    display: flex;
    align-items: center;
    gap: 10px;
    color: var(--text);
  }
  .label :global(svg) {
    color: var(--text-secondary);
  }
  .listen-only {
    color: var(--text-secondary);
    padding-left: 12px;
  }

  .toggles {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .toggle-row {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .toggle-row > :global(svg) {
    flex: none;
    color: var(--text-secondary);
  }
  .toggle-row span {
    flex: 1;
  }
  .warning {
    margin: -4px 0 0 30px;
    color: var(--warn);
    font-size: 12.5px;
  }

  .actions {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 8px;
    padding: 4px 0 12px;
    border-bottom: 1px solid var(--border);
  }
  .action {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 4px;
    padding: 10px 4px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--surface);
    font-size: 13px;
  }
  .action:hover:not(:disabled) {
    background: var(--surface-hover);
  }
  .action.primary:not(:disabled) {
    border-color: transparent;
    background: var(--accent);
    color: var(--on-accent);
  }
  .action.primary:hover:not(:disabled) {
    filter: brightness(1.08);
  }
  .action:disabled {
    color: var(--text-disabled);
  }

  .more {
    display: flex;
    align-items: center;
    gap: 12px;
    width: 100%;
    margin-top: 6px;
    padding: 10px 8px;
    border: 0;
    border-radius: var(--radius-small);
    background: transparent;
    text-align: left;
  }
  .more span {
    flex: 1;
  }
  .more:hover {
    background: var(--surface-hover);
  }
</style>
