(function () {
  try {
    var saved = localStorage.getItem('ride.theme');
    var pref = saved === 'light' || saved === 'dark' ? saved : 'system';
    var prefersDark =
      typeof window !== 'undefined' &&
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(prefers-color-scheme: dark)').matches;
    var resolved = pref === 'dark' || (pref === 'system' && prefersDark) ? 'dark' : 'light';
    var root = document.documentElement;
    root.dataset.theme = pref;
    root.classList.toggle('dark', resolved === 'dark');
  } catch (_) {}
})();
