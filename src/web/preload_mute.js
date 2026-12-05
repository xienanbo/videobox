(function () {
  if (window.top !== window) return;
  function muteAll() {
    if (document.visibilityState !== 'hidden') return;
    try {
      var els = document.querySelectorAll('video,audio');
      for (var i = 0; i < els.length; i++) { if (!els[i].muted) els[i].muted = true; }
    } catch (e) {}
  }
  document.addEventListener('play', function (e) {
    if (document.visibilityState === 'hidden' && e.target && e.target.muted === false) {
      try { e.target.muted = true; } catch (err) {}
    }
  }, true);
  document.addEventListener('visibilitychange', muteAll);
  setInterval(muteAll, 800);
})();
