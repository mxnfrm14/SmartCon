<script lang="ts">
  import Icon from "../components/Icon.svelte";
  import SubHeader from "../components/SubHeader.svelte";
  import Toggle from "../components/Toggle.svelte";
  import { t } from "../i18n";
  import { ipc } from "../services/ipc";
  import { app } from "../stores/app.svelte";

  let { onback }: { onback: () => void } = $props();
</script>

<SubHeader title={t("advanced.preferences")} {onback} />

<div class="list">
  {#if app.settings}
    <div class="row">
      <span class="text">
        <span>{t("prefs.listenOnly")}</span>
        <span class="hint">{t("prefs.listenOnlyHint")}</span>
      </span>
      <Toggle checked={app.settings.noMic} label={t("prefs.listenOnly")} onchange={(noMic) => app.update({ noMic })} />
    </div>
  {/if}
  <button class="row link" onclick={() => app.run(ipc.openWindowsCommunications)}>
    <span class="text">
      <span>{t("prefs.communications")}</span>
      <span class="hint">{t("prefs.communicationsHint")}</span>
    </span>
    <Icon name="external" size={18} />
  </button>
</div>

<style>
  .list {
    padding: 4px;
    border-radius: var(--radius);
    background: var(--surface);
    border: 1px solid var(--border);
  }
  .row {
    display: flex;
    align-items: center;
    gap: 12px;
    width: 100%;
    padding: 12px;
    border: 0;
    background: transparent;
    text-align: left;
  }
  .row + .row {
    border-top: 1px solid var(--border);
  }
  .link {
    border-radius: var(--radius-small);
  }
  .link:hover {
    background: var(--surface-hover);
  }
  .text {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .hint {
    font-size: 12.5px;
    color: var(--text-secondary);
  }
</style>
