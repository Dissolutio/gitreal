<script lang="ts">
  import { onMount } from "svelte";
  import type { MenuItem } from "./lib/menus";

  let { x, y, items, label, onSelect, onActivate, onItemContextMenu, onClose }: {
    x: number;
    y: number;
    items: MenuItem[];
    label?: string;
    onSelect?: (id: string) => void;
    /** Double-click, or Enter/Space, for lists where a single click does nothing. */
    onActivate?: (id: string, event: Event) => void;
    onItemContextMenu?: (id: string, event: MouseEvent) => void;
    onClose: () => void;
  } = $props();
  let menu: HTMLDivElement;
  let buttons: HTMLButtonElement[] = [];
  let left = $state(0);
  let top = $state(0);

  function position() {
    if (!menu) return;
    left = Math.max(8, Math.min(x, window.innerWidth - menu.offsetWidth - 8));
    top = Math.max(8, Math.min(y, window.innerHeight - menu.offsetHeight - 8));
  }

  function enabledIndices() {
    return items.flatMap((item, index) => item.disabled ? [] : [index]);
  }

  function moveFocus(direction: 1 | -1) {
    const enabled = enabledIndices();
    if (!enabled.length) return;
    const current = enabled.indexOf(document.activeElement === document.body
      ? -1
      : buttons.findIndex(button => button === document.activeElement));
    const next = current < 0
      ? enabled[direction > 0 ? 0 : enabled.length - 1]
      : enabled[(current + direction + enabled.length) % enabled.length];
    buttons[next]?.focus();
  }

  function handleKeydown(event: KeyboardEvent) {
    if (event.key === "Escape") {
      event.preventDefault();
      onClose();
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      moveFocus(event.key === "ArrowDown" ? 1 : -1);
    }
  }

  function handleItemKeydown(event: KeyboardEvent, id: string) {
    if (!onActivate || (event.key !== "Enter" && event.key !== " ")) return;
    event.preventDefault();
    // A held key that opened this list must not also activate its first item.
    if (!event.repeat) onActivate(id, event);
  }

  function handlePointerDown(event: PointerEvent) {
    if (menu && !menu.contains(event.target as Node)) onClose();
  }

  $effect(() => {
    position();
  });

  onMount(() => {
    position();
    buttons.find(button => button && !button.disabled)?.focus();
    const closeOnScroll = (event: Event) => {
      if (event.target !== menu) onClose();
    };
    window.addEventListener("resize", position);
    document.addEventListener("scroll", closeOnScroll, true);
    return () => {
      window.removeEventListener("resize", position);
      document.removeEventListener("scroll", closeOnScroll, true);
    };
  });
</script>

<svelte:window onkeydown={handleKeydown} onpointerdown={handlePointerDown} onblur={onClose} />

<div bind:this={menu} class="context-menu" role="menu" aria-label={label} style:left="{left}px" style:top="{top}px">
  {#each items as item, index (item.id)}
    <button
      bind:this={buttons[index]}
      role="menuitem"
      class:danger={item.danger}
      disabled={item.disabled}
      title={item.title}
      onclick={() => { onSelect?.(item.id); }}
      ondblclick={(event) => { onActivate?.(item.id, event); }}
      onkeydown={(event) => handleItemKeydown(event, item.id)}
      oncontextmenu={(event) => { onItemContextMenu?.(item.id, event); }}
    >{#if item.icon}<span class="ref-icon" aria-hidden="true">{item.icon}</span>{/if}{item.label}</button>
  {/each}
</div>
