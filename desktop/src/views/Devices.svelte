<script lang="ts">
  import Icon, { type IconName } from "../components/Icon.svelte";
  import SubHeader from "../components/SubHeader.svelte";
  import { t } from "../i18n";
  import { deviceLabel } from "../services/devices";
  import type { DeviceEntry } from "../services/ipc";
  import { app } from "../stores/app.svelte";

  let { onback }: { onback: () => void } = $props();

  const withDefault = (devices: DeviceEntry[]) => [{ id: "", name: "", available: true }, ...devices];
</script>

<SubHeader title={t("advanced.devices")} {onback} />

{#snippet group(title: string, icon: IconName, devices: DeviceEntry[], selected: string)}
  <h2>{title}</h2>
  <ul>
    {#each withDefault(devices) as device (device.id)}
      <li class:selected={device.id === selected} class:missing={!device.available}>
        <Icon name={icon} size={18} />
        <span>{deviceLabel(device)}</span>
        {#if device.id === selected}<Icon name="check" size={16} />{/if}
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
  .missing span {
    color: var(--text-secondary);
  }
</style>
