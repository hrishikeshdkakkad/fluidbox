const focusableControls = [
  "a[href]", "button", "input", "select", "textarea", "summary", "[tabindex]",
].join(",");

export function wrappedTabIndex(index: number, length: number, backwards: boolean): number | null {
  if (length === 0) return null;
  if (index < 0) return backwards ? length - 1 : 0;
  if (backwards && index === 0) return length - 1;
  if (!backwards && index === length - 1) return 0;
  return null;
}

export function trapDialogTab(
  event: { key: string; shiftKey: boolean; preventDefault: () => void },
  container: HTMLElement,
) {
  if (event.key !== "Tab") return;
  const controls = Array.from(container.querySelectorAll<HTMLElement>(focusableControls)).filter(
    (item) => item.tabIndex >= 0 && !item.matches(":disabled") &&
      item.getClientRects().length > 0 && getComputedStyle(item).visibility === "visible",
  );
  const index = controls.findIndex((item) => item === document.activeElement);
  const next = wrappedTabIndex(index, controls.length, event.shiftKey);
  if (next !== null) {
    event.preventDefault();
    controls[next].focus();
  }
}

export function openModal(dialog: HTMLDialogElement, opener: HTMLElement | null = null) {
  const previous = opener ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
  dialog.showModal();
  dialog.querySelector<HTMLElement>("[data-initial-focus]")?.focus();
  return () => {
    dialog.close();
    if (previous?.isConnected) previous.focus({ preventScroll: true });
  };
}
