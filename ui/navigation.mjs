export function createNavigation(document, window, onShow) {
  const $ = (id) => document.getElementById(id);
  const views = document.querySelectorAll('.view');
  const links = document.querySelectorAll('[data-view]');
  const history = [];
  let current = 'parse';

  function show(view, { back = false, scroll = 0 } = {}) {
    if (!back && current !== view) {
      history.push({ view: current, scroll: window.scrollY });
      if (history.length > 50) history.shift();
    }
    current = view;
    $('backView').disabled = !history.length;
    $('parseHome').hidden = view !== 'parse' || $('result').hidden;
    for (const node of views) node.hidden = node.id !== 'view-' + view;
    for (const link of links) {
      const selected = link.dataset.view === view;
      link.classList.toggle('active', selected);
      link.setAttribute('aria-current', selected ? 'page' : 'false');
    }
    onShow(view, back);
    window.scrollTo({ top: scroll, behavior: 'instant' });
  }

  $('backView').onclick = () => {
    const previous = history.pop();
    if (previous) show(previous.view, { back: true, scroll: previous.scroll });
  };
  for (const link of links) link.onclick = () => show(link.dataset.view);
  return { show };
}
