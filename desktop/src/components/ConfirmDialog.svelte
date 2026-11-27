<script lang="ts">
  // In-popup confirmation (native dialogs would steal focus and hide the popup).
  import { t } from "../i18n";
  import type { Confirmation } from "../stores/app.svelte";

  let { confirmation }: { confirmation: Confirmation } = $props();
</script>

<div class="scrim">
  <div class="dialog" role="alertdialog" aria-modal="true" aria-describedby="confirm-message">
    <p id="confirm-message">{confirmation.message}</p>
    <div class="buttons">
      <button class="button" onclick={() => confirmation.resolve(false)}>{t("dialog.cancel")}</button>
      <!-- svelte-ignore a11y_autofocus -->
      <button class="button primary" class:danger={confirmation.danger} autofocus onclick={() => confirmation.resolve(true)}>
        {confirmation.confirmLabel}
      </button>
    </div>
  </div>
</div>
