<script lang="ts">
  // Phase 2: read-only list. Pairing and phone actions come in Phase 3.
  import Icon from "../components/Icon.svelte";
  import SubHeader from "../components/SubHeader.svelte";
  import { t } from "../i18n";
  import { app } from "../stores/app.svelte";

  let { onback }: { onback: () => void } = $props();
  const snapshot = $derived(app.snapshot);
</script>

<SubHeader title={t("advanced.phones")} {onback} />

{#if !snapshot?.controlsAvailable}
  <p class="empty">{t("phones.unavailable")}</p>
{:else if snapshot.phones.length === 0}
  <p class="empty">{t("phones.empty")}</p>
{:else}
  <ul>
    {#each snapshot.phones as phone (phone.address)}
      <li class:active={phone.address === snapshot.selected}>
        <Icon name="phone" size={22} />
        <span class="name">{phone.name}</span>
        {#if phone.address === snapshot.selected}
          <span class="badge"><Icon name="check" size={14} />{t("phones.active")}</span>
        {/if}
      </li>
    {/each}
  </ul>
  <p class="count">{t("phones.count", { count: snapshot.phones.length })}</p>
{/if}

<style>
  ul {
    margin: 0;
    padding: 6px;
    list-style: none;
    border-radius: var(--radius);
    background: var(--surface);
    border: 1px solid var(--border);
  }
  li {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 12px;
    color: var(--text-secondary);
  }
  li + li {
    border-top: 1px solid var(--border);
  }
  .name {
    flex: 1;
    color: var(--text);
  }
  .active :global(svg) {
    color: var(--accent);
  }
  .badge {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 12px;
    color: var(--text-secondary);
  }
  .empty,
  .count {
    color: var(--text-secondary);
    padding: 0 4px;
  }
</style>
