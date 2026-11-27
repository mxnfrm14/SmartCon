<script lang="ts">
  import { t } from "../i18n";
  import Icon from "./Icon.svelte";

  let { title, onback }: { title: string; onback: () => void } = $props();
</script>

<header>
  <button class="back" aria-label={t("action.back")} title={t("action.back")} onclick={onback}>
    <Icon name="back" />
  </button>
  <h1>{title}</h1>
</header>

<style>
  header {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 4px 0 14px;
  }
  h1 {
    margin: 0;
    font-size: 17px;
    font-weight: 600;
  }
  .back {
    display: grid;
    place-items: center;
    width: 34px;
    height: 34px;
    border: 0;
    border-radius: var(--radius-small);
    background: transparent;
  }
  .back:hover {
    background: var(--surface-hover);
  }
</style>
