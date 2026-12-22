/**
 * Marks the page while its window is not the one in front, so endless
 * animations can rest there (`[data-window-behind]` in globals.css).
 */
export function trackWindowActivity(): void {
  const root = document.documentElement;
  const update = () =>
    root.toggleAttribute("data-window-behind", !document.hasFocus());
  window.addEventListener("focus", update);
  window.addEventListener("blur", update);
  update();
}
