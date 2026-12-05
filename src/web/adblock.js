(function () {
  // ---- 广告清理：开屏/弹层/信息流/前贴片（默认开启，可在设置里关闭） ----
  // 思路尽量通用：
  //   1) 已知站点的开屏广告容器在首帧前就用 CSS 隐藏，避免闪一下；
  //   2) 任何出现“广告倒计时”的覆盖层，向上找到广告容器隐藏（兜底新样式）；
  //   3) 任何带“广告”角标的信息流卡片，隐藏它所在的卡片；
  //   4) “跳过广告/关闭广告/跳过片头”等按钮自动点击（含 ::before 文字）。
  var ADBLOCK_ON = __VB_ADBLOCK__;
  function vbAdStart() {
    if (!ADBLOCK_ON || window.__vbAdRunning) return;
    if (!/^https?:$/.test(location.protocol)) return;
    window.__vbAdRunning = true;

    function adCls(el) {
      if (!el) return '';
      var c = el.className;
      if (typeof c === 'string') return c + ' ' + (el.id || '');
      if (c && typeof c.baseVal === 'string') return c.baseVal + ' ' + (el.id || '');
      return (el.id || '');
    }

    function adVisible(el) {
      try {
        var r = el.getBoundingClientRect();
        var cs = getComputedStyle(el);
        return r.width > 0 && r.height > 0 && cs.visibility !== 'hidden' && cs.display !== 'none' && +cs.opacity > 0;
      } catch (e) { return false; }
    }

    function adHide(el) {
      if (!el || el.__vbAdHidden) return;
      el.__vbAdHidden = true;
      try { el.style.setProperty('display', 'none', 'important'); } catch (e) {}
    }

    function adInjectCss() {
      if (document.getElementById('__vbAdStyle')) return;
      var root = document.head || document.documentElement;
      if (!root) return;
      try {
        var st = document.createElement('style');
        st.id = '__vbAdStyle';
        var css = '.m-top-ad,.feed-ad,.ad-wrapper,.ad_card,.ad-custom-wrap,.ad-box,.ad_wrap,[class*="adDrawer_"]{display:none!important}';
        // 爱奇艺开屏广告：首帧前直接隐藏，避免闪一下
        if (/iqiyi\.com$/i.test(location.hostname)) {
          css += '[class*="adScreen"]{display:none!important}';
        }
        st.textContent = css;
        root.appendChild(st);
      } catch (e) {}
    }

    // 信息流广告：角标文字恰好是“广告”，隐藏它所在的卡片
    function adHideFeeds() {
      var badges = document.querySelectorAll('span,div,i,em,b,a');
      for (var i = 0; i < badges.length; i++) {
        var b = badges[i];
        if (b.childElementCount > 2) continue;
        if ((b.textContent || '').trim() !== '广告') continue;
        var p = b, card = null;
        for (var d = 0; d < 6 && p.parentElement; d++) {
          p = p.parentElement;
          if (/card|item|feed|video|cover|poster|drawer/i.test(adCls(p))) {
            var r = p.getBoundingClientRect();
            if (r.width >= 60 && r.height >= 40 && r.width <= 1200 && r.height <= 700) { card = p; break; }
          }
        }
        if (card) adHide(card);
      }
      // 已知的广告位容器（内联 !important 的样式用 display 覆盖）
      var direct = document.querySelectorAll(
        '[class*="adDrawer_"],.ad_card,.ad-custom-wrap,.ad-box,.ad-wrapper,.feed-ad,.m-top-ad'
      );
      for (var j = 0; j < direct.length; j++) adHide(direct[j]);
    }

    // 首屏轮播里的推广位：整格摘除，避免留下空白格
    function adRemoveCarouselAds() {
      // 腾讯视频：缩略图轮播中的推广图（class=poster-ad，素材域名 pgdt.gtimg.cn）
      var items = document.querySelectorAll('.focus-list__item');
      for (var i = 0; i < items.length; i++) {
        var it = items[i];
        if (it.querySelector('img.poster-ad') || /pgdt\.gtimg\.cn/.test(it.innerHTML)) {
          if (it.parentNode) it.parentNode.removeChild(it);
        }
      }
      // 优酷：横向滑动条里的广告卡（角标可能是 tag_ad_，也可能只是文字“广告”），
      // 连外层槽位一起移除，避免轮播里留下空白格
      var slots = document.querySelectorAll('[class*="bullet_wrap_"]');
      for (var j = 0; j < slots.length; j++) {
        var slot = slots[j];
        var hit = slot.querySelector('[class*="tag_ad_"]');
        if (!hit) {
          var marks = slot.querySelectorAll('span,div,em,i,b');
          for (var k = 0; k < marks.length; k++) {
            if (marks[k].childElementCount <= 1 && (marks[k].textContent || '').trim() === '广告') {
              hit = marks[k];
              break;
            }
          }
        }
        if (hit && slot.parentNode) slot.parentNode.removeChild(slot);
      }
    }

    // 开屏/弹层广告：出现倒计时文字即视为广告覆盖层，向上找到广告容器隐藏。
    // 只藏最内层广告容器（display:none 让下面的页面内容立刻露出来），
    // 不能提前用 CSS 藏，否则芒果TV的轮播初始化会被卡住。
    function adHideSplash() {
      var all = document.querySelectorAll('body *');
      for (var i = 0; i < all.length; i++) {
        var el = all[i];
        if (el.childElementCount > 6) continue;
        if ((el.textContent || '').indexOf('广告倒计时') < 0) continue;
        var root = el, found = null;
        for (var d = 0; d < 8 && root.parentElement; d++) {
          root = root.parentElement;
          var c = adCls(root) + ' ' + (root.getAttribute('data-track-id') || '') +
            ' ' + (root.getAttribute('data-ai-entity') || '');
          if (/mgad__screen(\s|$)|adScreen|focus-home-ad|(^|\s)ad(\s|$)|广告/i.test(c)) {
            found = root;
            break;
          }
        }
        if (!found) {
          // 兜底：覆盖视口较大、绝对/固定定位的祖先
          root = el;
          for (var k = 0; k < 6 && root.parentElement; k++) {
            root = root.parentElement;
            var r = root.getBoundingClientRect();
            var pos = '';
            try { pos = getComputedStyle(root).position; } catch (e) {}
            if ((pos === 'fixed' || pos === 'absolute') && r.width > innerWidth * 0.5 && r.height > innerHeight * 0.3) {
              found = root;
              break;
            }
          }
        }
        if (found) adHide(found);
      }
    }

    // 可跳过广告：自动点击“跳过广告/关闭广告/跳过片头”等按钮
    var SKIP_TEXT = /^(跳过广告|关闭广告|跳过片头|跳过|关闭|skip ad|skip)$/i;
    function adText(el, pseudo) {
      var s = '';
      try { s = pseudo ? getComputedStyle(el, '::before').content : (el.textContent || ''); } catch (e) {}
      s = (s || '').replace(/^["']|["']$/g, '').trim();
      return s;
    }
    function adClickSkips() {
      var els = document.querySelectorAll('a,span,div,button,i,em');
      for (var i = 0; i < els.length; i++) {
        var el = els[i];
        if (el.__vbAdClicked || el.childElementCount > 0) continue;
        var t = adText(el, false);
        var pt = adText(el, true);
        var word = SKIP_TEXT.test(t) ? t : (SKIP_TEXT.test(pt) ? pt : '');
        if (!word) continue;
        var ok = /广告|skip/i.test(word);
        var p = el;
        for (var d = 0; d < 5 && p && !ok; d++, p = p.parentElement) {
          if (/(^|[\s_-])(ad|ads|advert|skip|close)([\s_-]|$)/i.test(adCls(p))) ok = true;
          var ptxt = p.textContent || '';
          if (ptxt.indexOf('广告') >= 0 && ptxt.length < 60) ok = true;
        }
        if (!ok || !adVisible(el)) continue;
        el.__vbAdClicked = true;
        try { el.click(); } catch (e) {}
      }
    }

    function adRun() {
      // 后台页面（例如预载页）不做全量扫描，避免白耗 CPU
      if (document.visibilityState === 'hidden') return;
      try {
        adInjectCss();
        adHideFeeds();
        adRemoveCarouselAds();
        adHideSplash();
        adClickSkips();
      } catch (e) {}
    }

    adInjectCss();
    adRun();
    if (document.readyState === 'loading') {
      document.addEventListener('DOMContentLoaded', adRun);
    }
    // 开屏广告通常 1~3 秒内出现，前 20 秒每 500ms 检查一次
    var ticks = 0;
    var adFast = setInterval(function () {
      adRun();
      if (++ticks >= 40) clearInterval(adFast);
    }, 500);
    // 之后每 3 秒兜底（信息流滚动加载、前贴片跳过按钮稍后出现）
    setInterval(adRun, 3000);
    // 后台页面不扫描；切到前台时立即补一次（预载页切换过来会走到这里）
    document.addEventListener('visibilitychange', function () {
      if (document.visibilityState === 'visible') adRun();
    });
    try {
      var adPending = false;
      var adObserver = new MutationObserver(function (muts) {
        // 弹幕/播放器内部的高频 DOM 变化不触发全量扫描
        for (var i = 0; i < muts.length; i++) {
          var t = muts[i].target;
          if (t && t.closest && t.closest('video,[class*="danmu"],[class*="barrage"],[class*="bullet"],[class*="subtitle"],[class*="player"]')) return;
        }
        if (adPending) return;
        adPending = true;
        setTimeout(function () { adPending = false; adRun(); }, 300);
      });
      if (document.documentElement) {
        adObserver.observe(document.documentElement, { childList: true, subtree: true });
      } else {
        document.addEventListener('DOMContentLoaded', function () {
          adObserver.observe(document.documentElement, { childList: true, subtree: true });
        });
      }
    } catch (e) {}
  }
  try { vbAdStart(); } catch (e) {}
})();
