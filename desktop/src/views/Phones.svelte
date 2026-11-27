<script lang="ts">
  // Authorized phones: select, disconnect, forget, pair. Rules live in the
  // engine (engine/src/phones.rs); this view only sends requests.
  import Icon from "../components/Icon.svelte";
  import SubHeader from "../components/SubHeader.svelte";
  import { t, type MessageKey } from "../i18n";
  import type { Phone, Snapshot } from "../services/ipc";
  import { app } from "../stores/app.svelte";

  let { onback }: { onback: () => void } = $props();

  const snapshot = $derived(app.snapshot);
  const running = $derived(snapshot !== null && !["stopped", "error"].includes(snapshot.state));
  const enabled = $derived(snapshot?.controlsAvailable ?? false);

  /** Firmware message, translated when known, raw English otherwise. */
  const firmwareMessage = $derived(
    snapshot?.messageKey ? t(snapshot.messageKey as MessageKey) : (snapshot?.message ?? null),
  );

  function phoneState(s: Snapshot, phone: Phone): string | null {
    if (phone.address !== s.selected) return null;
    if (!s.controlsAvailable) return t("phones.state.unknown");
    if (s.pairing > 0) return t("phones.state.pairing");
    if (s.hfp && s.a2dp) return t("phones.state.callsMedia");
    if (s.hfp) return t("phones.state.calls");
    if (s.a2dp) return t("phones.state.media");
    return t("phones.state.waiting");
  }

  async function forget(phone: Phone) {
    const name = phone.name || t("phones.unnamed");
    if (await app.confirm(t("phones.forgetConfirm", { name }), t("phones.forget"), true)) {
      await app.phone({ cmd: "forget", address: phone.address });
    }
  }
</script>

<SubHeader title={t("advanced.phones")} {onback} />

{#if !snapshot || !running}
  <p class="hint">{t("phones.unavailable")}</p>
{:else if snapshot.message === null}
  <p class="hint">{t("phones.waitingFirmware")}</p>
{:else}
  {#if !enabled}
    <p class="hint warn">{t("phones.stale")}</p>
  {:else if firmwareMessage}
    <p class="hint">{firmwareMessage}</p>
  {/if}

  {#if snapshot.phones.length === 0}
    <p class="hint">{t("phones.empty")}</p>
  {:else}
    <ul>
      {#each snapshot.phones as phone (phone.address)}
        {@const active = phone.address === snapshot.selected}
        {@const state = phoneState(snapshot, phone)}
        <li class:active>
          <Icon name="phone" size={22} />
          <div class="text">
            <span class="name">{phone.name || t("phones.unnamed")}</span>
            {#if state}<span class="state">{state}</span>{/if}
          </div>
          {#if active}
            <button class="button small" disabled={!enabled} onclick={() => app.phone({ cmd: "disconnect" })}>
              {t("phones.disconnect")}
            </button>
          {:else}
            <button class="button small" disabled={!enabled} onclick={() => app.phone({ cmd: "select", address: phone.address })}>
              {t("phones.use")}
            </button>
          {/if}
          <button
            class="icon-button"
            disabled={!enabled}
            aria-label={t("phones.forget")}
            title={t("phones.forget")}
            onclick={() => forget(phone)}
          >
            <Icon name="trash" size={18} />
          </button>
        </li>
      {/each}
    </ul>
    <p class="hint">{t("phones.count", { count: snapshot.phones.length })}</p>
  {/if}

  <section class="pairing">
    {#if snapshot.pairing > 0 && enabled}
      <p>{t("phones.pairingOpen", { seconds: snapshot.pairing })}</p>
      <button class="button" onclick={() => app.phone({ cmd: "cancel" })}>{t("phones.cancelPairing")}</button>
    {:else}
      <p>{t("phones.pairingHelp")}</p>
      <button class="button primary" disabled={!enabled} onclick={() => app.phone({ cmd: "pair" })}>
        {t("phones.pair")}
      </button>
    {/if}
  </section>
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
    gap: 10px;
    padding: 10px 8px 10px 12px;
    color: var(--text-secondary);
  }
  li + li {
    border-top: 1px solid var(--border);
  }
  .text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .name {
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .state {
    font-size: 12px;
  }
  .active > :global(svg) {
    color: var(--accent);
  }
  .icon-button {
    display: grid;
    place-items: center;
    width: 30px;
    height: 30px;
    padding: 0;
    border: 0;
    border-radius: var(--radius-small);
    background: transparent;
    color: var(--text-secondary);
  }
  .icon-button:hover:not(:disabled) {
    background: var(--surface-hover);
    color: var(--danger);
  }
  .icon-button:disabled {
    color: var(--text-disabled);
  }
  .hint {
    color: var(--text-secondary);
    padding: 0 4px;
    line-height: 1.4;
  }
  .hint.warn {
    color: var(--warn);
  }
  .pairing {
    display: flex;
    align-items: center;
    gap: 12px;
    margin-top: 8px;
    padding: 12px;
    border-radius: var(--radius);
    background: var(--surface);
    border: 1px solid var(--border);
  }
  .pairing p {
    flex: 1;
    margin: 0;
    font-size: 13px;
    color: var(--text-secondary);
  }
</style>
