<script lang="ts">
  import { t, type MessageKey } from "../i18n";
  import type { Snapshot } from "../services/ipc";
  import BatteryIcon from "./BatteryIcon.svelte";
  import Icon from "./Icon.svelte";
  import SignalBars from "./SignalBars.svelte";

  let { snapshot }: { snapshot: Snapshot } = $props();

  const connected = $derived(["connectedIdle", "callActive", "mediaActive"].includes(snapshot.state));
  const audio = $derived(snapshot.state === "callActive" || snapshot.state === "mediaActive");
  const phone = $derived(snapshot.phones.find((p) => p.address === snapshot.selected));

  const activityKey = $derived.by((): MessageKey => {
    switch (snapshot.state) {
      case "stopped":
        return "activity.stopped";
      case "connecting":
        return "activity.connecting";
      case "callActive":
        return "activity.call";
      case "mediaActive":
        return "activity.media";
      default:
        return "activity.idle";
    }
  });

  const subtitle = $derived(
    snapshot.state === "error" && snapshot.error
      ? t(`error.${snapshot.error.kind}`)
      : connected
        ? `${phone?.name ?? t("status.noPhone")} • ${t(activityKey)}`
        : t(activityKey),
  );
</script>

<section class="card" aria-live="polite">
  <div class="head">
    <span class="dot {snapshot.state}"></span>
    <div class="text">
      <div class="title">{t(`state.${snapshot.state}`)}</div>
      <div class="subtitle" class:error={snapshot.state === "error"}>{subtitle}</div>
    </div>
    <div class="indicators">
      {#if snapshot.battery !== null}<BatteryIcon level={snapshot.battery} />{/if}
      {#if snapshot.signal !== null}<SignalBars level={snapshot.signal} />{/if}
    </div>
  </div>

  <div class="diagram" class:connected class:audio>
    <div class="end">
      <Icon name="phone" size={34} />
      <span>{phone?.name ?? t("diagram.phone")}</span>
    </div>
    <span class="line"></span>
    <span class="hub"><Icon name="bluetooth" size={26} /></span>
    <span class="line"></span>
    <div class="end">
      <Icon name="laptop" size={34} />
      <span>{t("diagram.pc")}</span>
    </div>
  </div>
</section>

<style>
  .card {
    padding: 14px 16px 12px;
    border-radius: var(--radius);
    background: var(--surface);
    border: 1px solid var(--border);
  }
  .head {
    display: flex;
    align-items: flex-start;
    gap: 12px;
  }
  .dot {
    flex: none;
    width: 12px;
    height: 12px;
    margin-top: 4px;
    border-radius: 50%;
    background: var(--idle);
  }
  .dot.connecting {
    background: var(--warn);
    animation: pulse 1.2s ease-in-out infinite;
  }
  .dot.connectedIdle,
  .dot.callActive,
  .dot.mediaActive {
    background: var(--ok);
    box-shadow: 0 0 8px color-mix(in srgb, var(--ok) 60%, transparent);
  }
  .dot.error {
    background: var(--danger);
  }
  .text {
    flex: 1;
    min-width: 0;
  }
  .title {
    font-size: 15px;
    font-weight: 600;
  }
  .subtitle {
    color: var(--text-secondary);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .subtitle.error {
    white-space: normal;
    color: #ff9c9c;
  }
  .indicators {
    display: flex;
    align-items: center;
    gap: 10px;
    padding-top: 2px;
  }

  .diagram {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 12px;
    color: var(--text-secondary);
  }
  .end {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 4px;
    width: 86px;
    font-size: 12.5px;
    text-align: center;
  }
  .end span {
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* Dots drawn on a wider pseudo-element that slides with a GPU transform
     (cheaper than animating background-position, which repaints). */
  .line {
    position: relative;
    flex: 1;
    height: 3px;
    overflow: hidden;
    --dot: var(--text-disabled);
  }
  .line::before {
    content: "";
    position: absolute;
    inset: 0 0 0 -8px;
    background: radial-gradient(circle, var(--dot) 1.3px, transparent 1.6px) 0 0 / 8px 3px repeat-x;
  }
  .hub {
    display: grid;
    place-items: center;
    width: 46px;
    height: 46px;
    border-radius: 50%;
    background: var(--surface-strong);
    color: var(--text-secondary);
    transition: background 0.2s, box-shadow 0.2s;
  }
  .connected {
    color: var(--text);
  }
  .connected .hub {
    background: var(--accent);
    color: var(--on-accent);
    box-shadow: 0 0 18px color-mix(in srgb, var(--accent) 55%, transparent);
  }
  .connected .line {
    --dot: var(--accent);
  }
  .audio .line::before {
    animation: flow 0.9s linear infinite;
  }

  @keyframes flow {
    to {
      transform: translateX(8px);
    }
  }
  @keyframes pulse {
    50% {
      opacity: 0.35;
    }
  }
</style>
