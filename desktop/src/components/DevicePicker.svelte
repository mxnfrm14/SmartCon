<script lang="ts">
  import { deviceLabel } from "../services/devices";
  import type { DeviceEntry } from "../services/ipc";

  let {
    value,
    options,
    label,
    disabled = false,
    onchange,
  }: { value: string; options: DeviceEntry[]; label: string; disabled?: boolean; onchange: (value: string) => void } =
    $props();

  // "Windows default" first; a saved device that is not plugged in stays
  // visible (and selected), marked as not connected.
  const all = $derived.by(() => {
    const list: DeviceEntry[] = [{ id: "", name: "", available: true }, ...options];
    if (!list.some((d) => d.id === value)) list.push({ id: value, name: "", available: false });
    return list;
  });
</script>

<select aria-label={label} {disabled} {value} onchange={(e) => onchange(e.currentTarget.value)}>
  {#each all as option (option.id)}
    <option value={option.id}>{deviceLabel(option)}</option>
  {/each}
</select>

<style>
  select {
    width: 100%;
    height: 34px;
    padding: 0 30px 0 12px;
    border-radius: var(--radius-small);
    border: 1px solid var(--border);
    background: var(--surface-hover)
      url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='12' height='12' viewBox='0 0 24 24' fill='none' stroke='%23c9d1e0' stroke-width='2.4' stroke-linecap='round'%3E%3Cpath d='M6 9l6 6 6-6'/%3E%3C/svg%3E")
      no-repeat right 11px center;
    appearance: none;
    text-overflow: ellipsis;
  }
  select:hover:not(:disabled) {
    background-color: var(--surface-strong);
  }
  select:disabled {
    color: var(--text-disabled);
  }
  option {
    background: #222a40;
  }
</style>
