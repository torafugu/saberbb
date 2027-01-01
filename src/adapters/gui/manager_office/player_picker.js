(() => {
  const observer = new MutationObserver((changes) => {
    const triggers = new Map();
    for (const { target, attributeName } of changes) {
      if (target.matches(".office-player-trigger[aria-expanded='true']")) {
        triggers.set(target, attributeName === "aria-expanded" || triggers.get(target));
      }
    }

    for (const [trigger, opened] of triggers) {
      if (opened) {
        trigger.focus({ preventScroll: true });
      }

      const list = document.getElementById(trigger.getAttribute("aria-controls"));
      const row = document.getElementById(trigger.getAttribute("aria-activedescendant"));
      if (!row || !list?.contains(row)) continue;

      // Scroll just the popup, even when the selected row is outside the viewport.
      const top = list.getBoundingClientRect().top + list.clientTop;
      const bottom = top + list.clientHeight;
      const rowRect = row.getBoundingClientRect();
      if (rowRect.top < top) {
        list.scrollTop += rowRect.top - top;
      } else if (rowRect.bottom > bottom) {
        list.scrollTop += rowRect.bottom - bottom;
      }
    }
  });
  observer.observe(document.documentElement, {
    subtree: true,
    attributes: true,
    attributeFilter: ["aria-expanded", "aria-activedescendant"],
  });
})();
