<script lang="ts">
  import Icon from "../components/Icon.svelte";
  import SubHeader from "../components/SubHeader.svelte";
  import { t } from "../i18n";
  import { app } from "../stores/app.svelte";

  let { onback }: { onback: () => void } = $props();
</script>

<SubHeader title={t("advanced.about")} {onback} />

<div class="about">
  <span class="logo"><Icon name="wave" size={44} /></span>
  <h2>{t("app.name")}</h2>
  {#if app.info}
    <p class="version">{t("about.version", { version: app.info.version })}</p>
  {/if}
  <p>{t("about.description")}</p>
  {#if app.info?.simulated}<p class="tag">{t("about.simulated")}</p>{/if}
  {#if app.info?.debug}<p class="tag">{t("about.debug")}</p>{/if}
</div>

<style>
  .about {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 2px;
    padding: 20px 16px;
    text-align: center;
    border-radius: var(--radius);
    background: var(--surface);
    border: 1px solid var(--border);
  }
  .logo {
    color: var(--accent);
  }
  h2 {
    margin: 6px 0 0;
    font-size: 18px;
  }
  p {
    margin: 6px 0 0;
    color: var(--text-secondary);
    line-height: 1.4;
  }
  .version {
    margin-top: 0;
  }
  .tag {
    padding: 3px 10px;
    border-radius: 999px;
    background: var(--surface-strong);
    font-size: 12px;
  }
</style>
