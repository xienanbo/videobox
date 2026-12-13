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

    var HOST = location.hostname.toLowerCase();
    var IS_IQIYI = /(^|\.)iqiyi\.com$/.test(HOST);
    var IS_TENCENT = /(^|\.)v\.qq\.com$/.test(HOST);
    var IS_YOUKU = /(^|\.)youku\.com$/.test(HOST);
    var IS_MGTV = /(^|\.)mgtv\.com$/.test(HOST);
    var HAS_PAUSE_AD = IS_IQIYI || IS_TENCENT || IS_YOUKU || IS_MGTV;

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
      // 藏广告容器时顺手静音里面的短时广告音视频，避免“看不见却在放声音”；
      // 不暂停它们：站点通常靠广告视频的进度推进倒计时，暂停会卡住广告流程。
      try {
        var ms = el.querySelectorAll('video,audio');
        for (var mi = 0; mi < ms.length; mi++) {
          var m = ms[mi];
          if (m.duration && m.duration < 300) {
            try { m.muted = true; } catch (e) {}
          }
        }
      } catch (e) {}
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
          // 暂停广告：只隐藏广告画面，恢复视频原尺寸；不添加任何自己的遮罩
          css += '.maxPauseAd-container .ad-clickable{pointer-events:none!important}' +
            'html.vb-pause-ad .pause-main .pause-background,' +
            'html.vb-pause-ad .pause-main .main-img,' +
            'html.vb-pause-ad .pause-main .main-video,' +
            'html.vb-pause-ad .pause-main .sub-main{visibility:hidden!important;pointer-events:none!important}' +
            'html.vb-pause-ad .pause-main{pointer-events:none!important}' +
            'html.vb-pause-ad .iqp-player-videolayer[data-player-hook="videolayer"]{' +
            'top:0!important;left:0!important;width:100%!important;height:100%!important;' +
            'border-radius:0!important}';
        }
        // 腾讯视频全屏暂停广告：隐藏广告层，视频容器强制铺满，不移位、不缩小
        if (/v\.qq\.com$/i.test(location.hostname)) {
          css += '.txp_full_screen_pause-bg,' +
            '.txp_full_screen_pause-player-mask-btn,' +
            '.txp_zt_content,.plugin-creative-player,' +
            'div[data-role="creative-player-full-screen-pause-layer"]{display:none!important}' +
            'html.vb-pause-ad .txp_full_screen_pause-player-mask,' +
            'html.vb-pause-ad .txp_videos_container{' +
            'width:100%!important;height:100%!important;top:0!important;left:0!important}' +
            'html.vb-pause-ad .txp_videos_container{z-index:0!important}';
        }
        // 优酷暂停广告：暂停时插入的大幅广告/推荐浮层，直接把容器压成 0 尺寸，
        // 同时把被缩小的播放器视频拉回 100%（优酷没有关闭按钮，只能这样还原）
        if (/youku\.com$/i.test(location.hostname)) {
          css += '#click-close,.ad-effect,.ad-effect-details,div[class*="ad-effect"],' +
            'div.ad-button,#youku-pause-resource-container,.advertise-layer,' +
            '.youku-advertise-layer,.advertise-youku-tips,#youku-pause-container,' +
            'div.callEnd_box,div.callEnd_fixed_box,div[sourcetype*="Sbanner"],' +
            '.youku-player-paused-overlay,.youku-player-pause-ad,.p-layer-pause-wrap,' +
            '.yk-pause-layer,.h5player-paused-content,div[class*="pause-ad"],' +
            'div[class*="ad-pause"],[class*="pauseAd"],[class*="pause_ad"]{' +
            'display:none!important;visibility:hidden!important;opacity:0!important;' +
            'pointer-events:none!important;width:0!important;height:0!important;' +
            'overflow:hidden!important;z-index:-9999!important}' +
            '.youku-film-player video,.h5player video,.ykplayer video,#ykPlayer video,' +
            '#player video,video.h5-ext-layer-video{' +
            'width:100%!important;height:100%!important;max-width:100%!important;' +
            'max-height:100%!important;object-fit:contain!important}';
        }
        // 芒果TV 暂停广告：广告卡压成 0，暂停快照恢复全屏
        if (/mgtv\.com$/i.test(location.hostname)) {
          css += '.as-pause_creative-wrapper{width:0!important;height:0!important;' +
            'overflow:hidden!important;pointer-events:none!important}' +
            '.mango-ad-layer{display:none!important}' +
            '.as-pause-full_snapshot .as-pause-full_resume{display:none!important}' +
            '.as-pause-full_snapshot.small{transform:none!important;' +
            'width:100%!important;height:100%!important;top:0!important;left:0!important}' +
            'html.vb-pause-ad .as-pause-full_snapshot.small{transform:none!important}';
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

    // 爱奇艺顶部轮播 / 信息流里的游戏广告：
    // 这些卡片的链接统一指向 ads.game.iqiyi.com，标题可能是“无限月灵 / 原始传奇176 / 天尊传奇”等，
    // 按链接域名整卡隐藏，标题换多少次都能命中。
    function adRemoveGameAds() {
      if (!IS_IQIYI) return;
      var links = document.querySelectorAll(
        'a[href*="ads.game.iqiyi.com"],a[href*="ads.iqiyi.com"]'
      );
      for (var i = 0; i < links.length; i++) {
        var a = links[i];
        if (a.__vbAdHidden) continue;
        // 顶部大图广告：藏整块海报区域（含标题/按钮），不留广告画面
        var hero = a.closest(
          '[class*="focusSlide_recomThumbNormal"],[class*="focusSlide_recomThumbMeta"]'
        );
        if (hero) {
          adHide(hero);
          continue;
        }
        // 信息流横卡：藏“图+标题”整行，避免只留半张卡
        var row = a.closest('[class*="imageTitleInRow"]');
        if (row) {
          adHide(row);
          continue;
        }
        // 缩略图轮播：广告直接挂在列表容器下，藏掉这一格
        var slot = a.closest('[class*="thumbnailItem"],[class*="videoListItem"]');
        if (slot) {
          adHide(slot);
        } else {
          adHide(a);
        }
      }
      // 带【广告】角标的卡片（角标不一定在 a 上）
      var marks = document.querySelectorAll('span,div,em,i,b,a');
      for (var j = 0; j < marks.length; j++) {
        var el = marks[j];
        if (el.__vbAdHidden || el.childElementCount > 3) continue;
        if ((el.textContent || '').trim().indexOf('【广告】') !== 0) continue;
        var card = el.closest(
          '[class*="focusSlide_recomThumbNormal"],[class*="focusSlide_recomThumbMeta"],' +
          '[class*="imageTitleInRow"],[class*="thumbnailItem"],[class*="videoListItem"]'
        );
        adHide(card || el);
      }
    }

    // ---- 暂停广告：只关掉站点自己的广告层，不注入任何遮罩 ----
    // 站点在暂停时插入广告/缩小画面；这里在 pause 事件后快速把广告层关掉并恢复原尺寸，
    // 让画面停在用户暂停的那一帧。
    var pauseTimer = 0;
    var pauseVideo = null;
    var pauseUntil = 0;
    var pauseTick = 0;

    function pauseAdStop() {
      if (pauseTimer) {
        clearInterval(pauseTimer);
        pauseTimer = 0;
      }
      pauseVideo = null;
      try { document.documentElement.classList.remove('vb-pause-ad'); } catch (e) {}
    }

    function pauseAdClickClose() {
      // 只点明确的广告关闭按钮，绝不点“继续播放”
      var words = /^(关闭广告|关闭此广告|关闭暂停广告|跳过广告)$/;
      var els = document.querySelectorAll('div,span,button,a,i,em');
      for (var i = 0; i < els.length; i++) {
        var el = els[i];
        if (el.__vbAdClicked || el.childElementCount > 2) continue;
        var t = '';
        try { t = (el.textContent || '').trim(); } catch (e) {}
        if (!words.test(t) || !adVisible(el)) continue;
        var r = el.getBoundingClientRect();
        var vr = pauseVideo ? pauseVideo.getBoundingClientRect() : null;
        if (vr && (r.right < vr.left || r.left > vr.right || r.bottom < vr.top || r.top > vr.bottom)) continue;
        el.__vbAdClicked = true;
        try { el.click(); } catch (e) {}
      }
    }

    function pauseAdRun() {
      if (!pauseVideo || Date.now() > pauseUntil) { pauseAdStop(); return; }
      if (!pauseVideo.paused) { pauseAdStop(); return; }
      pauseTick++;
      if (IS_IQIYI) {
        var ad = document.querySelector('.maxPauseAd-container');
        if (ad) {
          // 立刻藏住广告画面并把视频层恢复成播放器大小，再点站点自己的“关闭广告”按钮
          try { document.documentElement.classList.add('vb-pause-ad'); } catch (e) {}
          var close = document.querySelector('.pause-max-close-btn');
          if (close) { try { close.click(); } catch (e) {} }
        }
      }
      if (IS_TENCENT) {
        var tx = document.querySelector(
          '.txp_full_screen_pause-bg,.txp_full_screen_pause-player-mask,' +
          'div[data-role="creative-player-full-screen-pause-layer"]'
        );
        if (tx) {
          try { document.documentElement.classList.add('vb-pause-ad'); } catch (e) {}
        }
      }
      if (IS_MGTV) {
        var mg = document.querySelector(
          '.as-pause_creative-wrapper,.mango-ad-layer,.as-pause-full_snapshot.small'
        );
        if (mg) {
          try { document.documentElement.classList.add('vb-pause-ad'); } catch (e) {}
        }
      }
      if (IS_YOUKU) {
        // 优酷会把 video 缩到 158x84 再盖广告；直接拉回播放器大小
        try {
          var vr = pauseVideo.getBoundingClientRect();
          if (vr.width > 0 && vr.width < 300) {
            pauseVideo.style.setProperty('width', '100%', 'important');
            pauseVideo.style.setProperty('height', '100%', 'important');
            pauseVideo.style.setProperty('object-fit', 'contain', 'important');
            var vp = pauseVideo.parentElement;
            if (vp && vp.getBoundingClientRect().width < 300) {
              vp.style.setProperty('width', '100%', 'important');
              vp.style.setProperty('height', '100%', 'important');
            }
          }
        } catch (e) {}
        if (pauseTick % 3 === 0) pauseAdClickClose();
      }
      // 广告已经被站点收起时，撤掉我们的辅助样式
      if (!document.querySelector('.maxPauseAd-container,.txp_full_screen_pause-bg,' +
          '.txp_full_screen_pause-player-mask,div[data-role="creative-player-full-screen-pause-layer"],' +
          '.as-pause_creative-wrapper,.mango-ad-layer,.as-pause-full_snapshot.small')) {
        try { document.documentElement.classList.remove('vb-pause-ad'); } catch (e) {}
      }
    }

    function pauseAdBegin(v) {
      if (!HAS_PAUSE_AD || !v || v.tagName !== 'VIDEO' || v.ended) return;
      if (document.visibilityState === 'hidden') return;
      pauseVideo = v;
      pauseUntil = Date.now() + 6000;
      if (!pauseTimer) pauseTimer = setInterval(pauseAdRun, 120);
      pauseAdRun();
    }

    document.addEventListener('pause', function (e) {
      pauseAdBegin(e.target);
    }, true);
    document.addEventListener('play', function (e) {
      if (e.target === pauseVideo) pauseAdStop();
    }, true);
    document.addEventListener('emptied', function (e) {
      if (e.target === pauseVideo) pauseAdStop();
    }, true);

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
        adRemoveGameAds();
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
