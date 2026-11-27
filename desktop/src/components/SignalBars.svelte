<script lang="ts">
  import { t } from "../i18n";

  let { level }: { level: number } = $props();
</script>

<span class="bars" role="img" aria-label={t("status.signal", { level })} title={t("status.signal", { level })}>
  {#each [1, 2, 3, 4, 5] as bar (bar)}
    <span class="bar" class:lit={bar <= level} style:height="{4 + bar * 3}px"></span>
  {/each}
</span>

<style>
  .bars {
    display: inline-flex;
    align-items: flex-end;
    gap: 2px;
    height: 19px;
  }
  .bar {
    width: 4px;
    border-radius: 1.5px;
    background: var(--surface-strong);
  }
  .lit {
    background: var(--accent);
  }
</style>
