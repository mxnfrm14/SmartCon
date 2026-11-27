<script lang="ts">
  // Numeric comparison: shown over any page while the firmware waits for the user.
  import { t } from "../i18n";
  import type { Snapshot } from "../services/ipc";
  import { app } from "../stores/app.svelte";

  let { pending }: { pending: NonNullable<Snapshot["pending"]> } = $props();

  const digits = $derived(String(pending.number).padStart(6, "0"));
</script>

<div class="scrim">
  <div class="dialog" role="alertdialog" aria-modal="true" aria-labelledby="pairing-title">
    <h2 id="pairing-title">{t("pairing.title")}</h2>
    {#if pending.confirmed}
      <p>{t("pairing.waiting")}</p>
    {:else}
      <p class="number" aria-label={digits.split("").join(" ")}>{digits.slice(0, 3)} {digits.slice(3)}</p>
      <p>{t("pairing.compare")}</p>
      <div class="buttons">
        <button class="button" onclick={() => app.phone({ cmd: "reject" })}>{t("pairing.reject")}</button>
        <button class="button primary" onclick={() => app.phone({ cmd: "approve" })}>{t("pairing.approve")}</button>
      </div>
    {/if}
  </div>
</div>

<style>
  h2 {
    margin: 0 0 8px;
    font-size: 15px;
    font-weight: 600;
  }
  .number {
    margin: 12px 0;
    font-size: 34px;
    font-weight: 600;
    letter-spacing: 3px;
    text-align: center;
    font-variant-numeric: tabular-nums;
  }
</style>
