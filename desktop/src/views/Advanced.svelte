<script lang="ts" module>
  export type AdvancedPage = "phones" | "devices" | "preferences" | "diagnostics" | "about";
</script>

<script lang="ts">
  import NavRow from "../components/NavRow.svelte";
  import SubHeader from "../components/SubHeader.svelte";
  import { t } from "../i18n";

  let { onback, onopen }: { onback: () => void; onopen: (page: AdvancedPage) => void } = $props();
</script>

<SubHeader title={t("advanced.title")} {onback} />

<div class="list">
  <NavRow icon="phone" title={t("advanced.phones")} hint={t("advanced.phonesHint")} onclick={() => onopen("phones")} />
  <NavRow icon="bluetooth" title={t("advanced.devices")} hint={t("advanced.devicesHint")} onclick={() => onopen("devices")} />
  <NavRow
    icon="sliders"
    title={t("advanced.preferences")}
    hint={t("advanced.preferencesHint")}
    onclick={() => onopen("preferences")}
  />
  <NavRow
    icon="usb"
    title={t("advanced.diagnostics")}
    hint={t("advanced.diagnosticsHint")}
    onclick={() => onopen("diagnostics")}
  />
  <hr />
  <NavRow icon="info" title={t("advanced.about")} hint={t("advanced.aboutHint")} onclick={() => onopen("about")} />
</div>

<style>
  .list {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 6px;
    border-radius: var(--radius);
    background: var(--surface);
    border: 1px solid var(--border);
  }
  hr {
    width: calc(100% - 24px);
    margin: 4px auto;
    border: 0;
    border-top: 1px solid var(--border);
  }
</style>
