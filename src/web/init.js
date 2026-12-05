(function () {
  if (window.top !== window) return;
  if (window.__vbInjected) return;
  window.__vbInjected = true;
  window.__vbIcons = window.__vbIcons || __VB_ICON_MAP__;

  var css = 'html,body,*{scrollbar-width:none!important}' +
    '*::-webkit-scrollbar{width:0!important;height:0!important}';

  // 弹幕开关完全交给站点自己记忆（localStorage / 账号设置），这里不改写、不自动点击。

  function injectCss() {
    if (document.getElementById('__vbStyle')) return;
    var root = document.head || document.documentElement;
    if (!root) return;
    try {
      var st = document.createElement('style');
      st.id = '__vbStyle';
      st.textContent = css;
      root.appendChild(st);
    } catch (e) {}
  }

  function makeIconImg(key) {
    var src = null;
    try { src = (window.__vbIcons && key) ? window.__vbIcons[key] : null; } catch (e) {}
    if (!src) return null;
    var img = document.createElement('img');
    img.src = src;
    img.alt = '';
    img.style.cssText = 'width:100%;height:100%;object-fit:contain;display:block;';
    return img;
  }

  function fillIcon(slot, key) {
    if (!slot || !key) return;
    var img = makeIconImg(key);
    if (!img) return;
    slot.style.background = 'transparent';
    slot.style.overflow = 'hidden';
    slot.textContent = '';
    slot.appendChild(img);
  }

  function applyIcons() {
    try {
      var cards = document.querySelectorAll('.card[data-site]');
      for (var j = 0; j < cards.length; j++) {
        fillIcon(cards[j].querySelector('.logo'), cards[j].getAttribute('data-site'));
      }
    } catch (e) {}
  }

  window.__vbSetIcons = function (map) {
    window.__vbIcons = map || {};
    applyIcons();
  };

  function boot() { injectCss(); applyIcons(); }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot); else boot();
  boot();
  // 启动页的卡片可能晚于脚本出现，前 20 秒每秒补一次；站点页没有卡片，1 秒后停止。
  var retries = 0;
  var bootTimer = setInterval(function () {
    boot();
    var hasCards = !!document.querySelector('.card[data-site]');
    if (!hasCards || ++retries >= 20) clearInterval(bootTimer);
  }, 1000);

  document.addEventListener('mousemove', function (e) {
    if (e.clientY <= 2) { try { window.ipc.postMessage('bar:show'); } catch (err) {} }
  }, true);

  // 站点表由 Rust 侧单一来源注入，顺序与 Alt+1..N 对应
  var VB_SITES = __VB_SITES_JSON__;
  var SITE_ORIGINS = {};
  for (var si = 0; si < VB_SITES.length; si++) SITE_ORIGINS[VB_SITES[si].key] = VB_SITES[si].home;

  // 鼠标移到站点入口时预连接（TCP+TLS 提前完成），点击时首字节更快
  var preconnected = {};
  function preconnectSite(key) {
    var origin = SITE_ORIGINS[key];
    if (!origin || preconnected[key]) return;
    preconnected[key] = true;
    try {
      var l = document.createElement('link');
      l.rel = 'preconnect';
      l.href = origin;
      document.head.appendChild(l);
    } catch (e) {}
  }
  document.addEventListener('mouseover', function (e) {
    var t = e.target;
    var el = t && t.closest ? t.closest('.card[data-site]') : null;
    if (el) preconnectSite(el.getAttribute('data-site'));
  }, true);

  document.addEventListener('keydown', function (e) {
    if (!e.altKey || e.ctrlKey || e.shiftKey) return;
    var n = parseInt(e.key, 10);
    if (e.key === 'h' || e.key === 'H') {
      try { window.ipc.postMessage('home'); } catch (err) {}
      e.preventDefault(); e.stopPropagation();
    } else if (n >= 1 && n <= VB_SITES.length) {
      try { window.ipc.postMessage('nav:' + VB_SITES[n - 1].home); } catch (err) {}
      e.preventDefault(); e.stopPropagation();
    } else if (e.key === 'ArrowLeft') {
      history.back(); e.preventDefault(); e.stopPropagation();
    } else if (e.key === 'ArrowRight') {
      history.forward(); e.preventDefault(); e.stopPropagation();
    } else if (e.key === 'r' || e.key === 'R') {
      location.reload(); e.preventDefault(); e.stopPropagation();
    }
  }, true);
})();
