// Apply a saved sky before first paint. All storage is optional.
;(() => {
  const root = document.documentElement
  try {
    const theme = localStorage.getItem('cielon-theme')
    if (['sunset', 'midnight', 'daylight', 'obsidian'].includes(theme)) root.dataset.theme = theme
    if (localStorage.getItem('cielon-motion') === 'paused') root.classList.add('paused')
    if (
      !location.hash &&
      !sessionStorage.getItem('cielon-intro') &&
      document.currentScript.hasAttribute('data-intro')
    ) {
      sessionStorage.setItem('cielon-intro', '1')
      root.classList.add('opening')
    }
  } catch {}
})()
