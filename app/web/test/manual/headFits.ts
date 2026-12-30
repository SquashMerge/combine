/** Gives `tile` every tenth width from the smallest a split allows (160 px) to 400, one after the other. */
export async function atWidths(tile: HTMLElement, look: (width: number) => void): Promise<void> {
  const was = tile.style.cssText;
  for (let width = 160; width <= 400; width += 10) {
    tile.style.cssText = `${was};box-sizing:border-box;min-width:${width}px;max-width:${width}px`;
    await new Promise((done) => { setTimeout(done, 30); });
    look(width);
  }
  tile.style.cssText = was;
}

/**
 * What doesn't fit in the line over a web page at those widths: a button that isn't whole inside the
 * tile or isn't what a press at its middle meets, and words on the sandbox that are cut short.
 */
export async function headFaults(tile: HTMLElement): Promise<string[]> {
  const faults: string[] = [];
  await atWidths(tile, (width) => {
    const box = tile.getBoundingClientRect();
    const buttons = [...tile.querySelectorAll<HTMLElement>('.web-head button')];
    if (Math.round(box.width) !== width || !buttons.some((one) => one.className === 'web-menu')) faults.push(`${width}: not drawn`);
    for (const button of buttons) {
      const at = button.getBoundingClientRect();
      const met = document.elementFromPoint(at.x + at.width / 2, at.y + at.height / 2);
      const name = button.getAttribute('aria-label') ?? button.textContent;
      // A button that is off takes no press, but the document still finds it there.
      if (at.left < box.left || at.right > box.right || met === null || !button.contains(met)) faults.push(`${width}: ${name}`);
      if (button.matches('.web-unsandboxed') && button.scrollWidth > button.clientWidth) faults.push(`${width}: ${name} is cut`);
    }
  });
  return faults;
}
