<script lang="ts">
  import Icon, { type IconName } from "./Icon.svelte";

  let { icon, title, hint, onclick }: { icon: IconName; title: string; hint: string; onclick: () => void } = $props();
</script>

<button class="row" {onclick}>
  <span class="icon"><Icon name={icon} size={24} /></span>
  <span class="text">
    <span class="title">{title}</span>
    <span class="hint">{hint}</span>
  </span>
  <Icon name="chevron" size={18} />
</button>

<style>
  .row {
    display: flex;
    align-items: center;
    gap: 14px;
    width: 100%;
    padding: 12px 12px 12px 14px;
    border: 0;
    border-radius: var(--radius-small);
    background: transparent;
    text-align: left;
  }
  .row:hover {
    background: var(--surface-hover);
  }
  .icon {
    display: grid;
    color: var(--text-secondary);
  }
  .text {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .title {
    font-size: 14.5px;
  }
  .hint {
    font-size: 12.5px;
    color: var(--text-secondary);
  }
</style>
