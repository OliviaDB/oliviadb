// SPDX-License-Identifier: Apache-2.0
// Material emits document$ again after instant navigation.
document$.subscribe(() => {
  document.querySelectorAll('figure.olv-diagram').forEach(figure => {
    const svg = figure.querySelector('svg');
    if (!svg || figure.querySelector('.olv-diagram-viewport')) return;

    const graphic = figure.querySelector(':scope > p:has(> svg:only-child)') || svg;
    const viewport = document.createElement('div');
    viewport.className = 'olv-diagram-viewport';
    const button = document.createElement('button');
    button.className = 'md-button olv-diagram-zoom';
    button.type = 'button';
    button.textContent = 'Full-size diagram';
    button.setAttribute('aria-pressed', 'false');
    graphic.before(button, viewport);
    viewport.append(graphic);

    button.addEventListener('click', () => {
      const zoomed = button.getAttribute('aria-pressed') === 'false';
      button.setAttribute('aria-pressed', String(zoomed));
      if (zoomed) {
        viewport.setAttribute('role', 'region');
        viewport.setAttribute('aria-label', figure.querySelector('figcaption')?.textContent.trim() || 'Diagram');
        viewport.tabIndex = 0;
      } else {
        viewport.scrollLeft = 0;
        viewport.removeAttribute('tabindex');
        viewport.removeAttribute('aria-label');
        viewport.removeAttribute('role');
      }
    });
  });
});
