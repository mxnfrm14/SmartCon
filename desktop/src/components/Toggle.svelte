<script lang="ts">
  let {
    checked,
    label,
    disabled = false,
    title,
    onchange,
  }: { checked: boolean; label: string; disabled?: boolean; title?: string; onchange: (value: boolean) => void } =
    $props();
</script>

<button
  class="toggle"
  class:on={checked}
  role="switch"
  aria-checked={checked}
  aria-label={label}
  {disabled}
  {title}
  onclick={() => onchange(!checked)}
>
  <span class="knob"></span>
</button>

<style>
  .toggle {
    position: relative;
    flex: none;
    width: 40px;
    height: 20px;
    padding: 0;
    border-radius: 10px;
    border: 1px solid var(--text-secondary);
    background: transparent;
    transition: background 0.15s, border-color 0.15s;
  }
  .knob {
    position: absolute;
    top: 3px;
    left: 4px;
    width: 12px;
    height: 12px;
    border-radius: 50%;
    background: var(--text-secondary);
    transition: transform 0.15s, background 0.15s;
  }
  .on {
    background: var(--accent);
    border-color: var(--accent);
  }
  .on .knob {
    transform: translateX(19px);
    background: var(--on-accent);
  }
  .toggle:disabled {
    opacity: 0.45;
  }
</style>
