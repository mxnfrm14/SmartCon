<script lang="ts">
  import { t } from "../i18n";

  let { level }: { level: number } = $props();
  const label = $derived(t("status.battery", { level }));
</script>

<span class="battery" class:low={level <= 1} role="img" aria-label={label} title={label}>
  <span class="fill" style:width="{(level / 5) * 100}%"></span>
</span>

<style>
  .battery {
    position: relative;
    display: inline-block;
    width: 24px;
    height: 12px;
    padding: 1.5px;
    border: 1.5px solid var(--text-secondary);
    border-radius: 3px;
  }
  .battery::after {
    content: "";
    position: absolute;
    right: -4.5px;
    top: 2.5px;
    width: 2px;
    height: 4px;
    border-radius: 0 1px 1px 0;
    background: var(--text-secondary);
  }
  .fill {
    display: block;
    height: 100%;
    border-radius: 1px;
    background: var(--text);
  }
  .low .fill {
    background: var(--danger);
  }
</style>
