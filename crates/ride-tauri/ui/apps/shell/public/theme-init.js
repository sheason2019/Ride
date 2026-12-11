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

    var ua = typeof navigator !== 'undefined' ? navigator.userAgent.toLowerCase() : '';
    var isMobileUa =
      ua.includes('android') || ua.includes('iphone') || ua.includes('ipad') || ua.includes('ipod');
    var isVibrancyDesktopUa = !isMobileUa && (ua.includes('mac') || ua.includes('windows'));
    var hasNativeVibrancy =
      typeof window !== 'undefined' &&
      (window.__RIDE_NATIVE_VIBRANCY__ === true ||
        ('__TAURI_INTERNALS__' in window && isVibrancyDesktopUa));
    if (hasNativeVibrancy) {
      root.dataset.nativeVibrancy = 'true';
    } else {
      delete root.dataset.nativeVibrancy;
    }
    root.dataset.glassTier = hasNativeVibrancy
      ? 'native-vibrancy'
      : isMobileUa
        ? 'mobile-alpha'
        : 'web-blur';
  } catch (_) {}
})();
