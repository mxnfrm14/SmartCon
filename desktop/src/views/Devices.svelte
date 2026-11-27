<script lang="ts">
  import Icon, { type IconName } from "../components/Icon.svelte";
  import SubHeader from "../components/SubHeader.svelte";
  import { t } from "../i18n";
  import { app } from "../stores/app.svelte";

  let { onback }: { onback: () => void } = $props();
</script>

<SubHeader title={t("advanced.devices")} {onback} />

{#snippet group(title: string, icon: IconName, devices: string[], selected: string)}
  <h2>{title}</h2>
  <ul>
    {#each devices as device (device)}
      <li class:selected={device === selected}>
        <Icon name={icon} size={18} />
        <span>{device === "" ? t("audio.default") : device}</span>
        {#if device === selected}<Icon name="check" size={16} />{/if}
      </li>
    {/each}
  </ul>
{/snippet}

{@render group(t("devices.outputs"), "speaker", app.devices.outputs, app.settings?.output ?? "")}
{@render group(t("devices.inputs"), "mic", app.devices.inputs, app.settings?.microphone ?? "")}

<style>
  h2 {
    margin: 4px 4px 8px;
    font-size: 13px;
    font-weight: 600;
    color: var(--text-secondary);
  }
  ul {
    margin: 0 0 16px;
    padding: 4px;
    list-style: none;
    border-radius: var(--radius);
    background: var(--surface);
    border: 1px solid var(--border);
  }
  li {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 12px;
    color: var(--text-secondary);
  }
  li span {
    flex: 1;
    color: var(--text);
  }
  .selected :global(svg) {
    color: var(--accent);
  }
</style>
