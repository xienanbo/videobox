//! 应用主体：WebView 生命周期、界面状态机与事件分发。
//!
//! 三个界面（内容页、左侧菜单、标题栏）共享一个 `WebViewContext`；状态集中
//! 在 [`App`] 里，平台细节由 [`crate::platform`] 承担，页面资源由 [`crate::ui`] 渲染。

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopProxy};
use tao::window::{Fullscreen, Window};
use wry::{
    MemoryUsageLevel, NewWindowFeatures, NewWindowResponse, WebContext, WebView, WebViewBuilder,
    WebViewBuilderExtWindows, WebViewExtWindows,
};

use crate::icons;
use crate::ipc::{self, Action, MenuAction, Source, WindowAction};
use crate::platform;
use crate::settings::{Settings, StartupMode};
use crate::sites;
use crate::ui;
use crate::update;

const MENU_HIDE_DELAY: Duration = Duration::from_millis(220);

pub enum UserEvent {
    Action { source: Source, action: Action },
    Title { source: Source, title: String },
    Fullscreen { source: Source, on: bool },
    UpdateReady(update::CheckResult),
    IconsUpdated(BTreeMap<String, String>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuPresent {
    Hidden,
    Hover,
    Docked,
}

struct MenuState {
    present: MenuPresent,
    /// 点击固定模式：悬停不再生效，直到再次点击关闭
    click_mode: bool,
    in_bar: bool,
    in_menu: bool,
    /// 离开热区后的延迟收起时间点
    hide_at: Option<Instant>,
}

impl MenuState {
    fn new(docked: bool) -> Self {
        Self {
            present: if docked {
                MenuPresent::Docked
            } else {
                MenuPresent::Hidden
            },
            click_mode: docked,
            in_bar: false,
            in_menu: false,
            hide_at: None,
        }
    }

    fn visible(&self) -> bool {
        self.present != MenuPresent::Hidden
    }

    fn docked(&self) -> bool {
        self.present == MenuPresent::Docked
    }

    fn schedule_hide(&mut self) {
        self.hide_at = Some(Instant::now() + MENU_HIDE_DELAY);
    }

    fn cancel_hide(&mut self) {
        self.hide_at = None;
    }

    fn hide_if_idle(&mut self) -> bool {
        if self.present == MenuPresent::Hover && !self.click_mode && !self.in_bar && !self.in_menu {
            self.present = MenuPresent::Hidden;
            true
        } else {
            false
        }
    }

    /// 到点后收起悬浮菜单；返回是否真的改变了可见性。
    fn poll_hide(&mut self) -> bool {
        match self.hide_at {
            Some(deadline) if Instant::now() >= deadline => {
                self.hide_at = None;
                self.hide_if_idle()
            }
            _ => false,
        }
    }
}

pub struct App {
    window: Window,
    content: WebView,
    bar: WebView,
    menu_view: WebView,
    preload: Option<WebView>,
    preload_site: Option<String>,
    preload_title: String,
    icons: BTreeMap<String, String>,
    settings: Settings,
    proxy: EventLoopProxy<UserEvent>,
    /// 当前活动内容页。预载页切换过来后会变成 `Preload`。
    active: Source,
    /// 站点视频自己的全屏状态（Fullscreen API）
    page_fullscreen: bool,
    bar_shown: bool,
    compact: bool,
    menu: MenuState,
    low_mem: bool,
}

impl App {
    pub fn new(
        window: Window,
        context: &mut WebContext,
        event_loop: &EventLoop<UserEvent>,
    ) -> anyhow::Result<Self> {
        let settings = Settings::load();
        let icons = icons::load_all();
        let proxy = event_loop.create_proxy();
        let browser_args = browser_args();

        let size = window.inner_size();
        let scale = window.scale_factor();
        let w = size.width as f64 / scale;
        let h = size.height as f64 / scale;

        let last_site = sites::load_last_site();
        let last_url = sites::load_last_url();
        let start_target = match settings.startup {
            StartupMode::Home => None,
            StartupMode::LastSite => last_site.clone(),
            StartupMode::LastVideo => last_url.clone().or_else(|| last_site.clone()),
        };

        let init_script = ui::init_script(settings.adblock, &icons);

        let content_builder =
            WebViewBuilder::new_with_web_context(context).with_background_color(ui::DARK_BG);
        let content_builder = match start_target.as_deref() {
            Some(url) => content_builder.with_url(url),
            None => content_builder.with_html(ui::launcher_html(&icons)),
        };
        let content = content_builder
            .with_bounds(ui::rect(0.0, ui::BAR_HEIGHT, w, h - ui::BAR_HEIGHT))
            .with_initialization_script(init_script.clone())
            .with_focused(true)
            .with_document_title_changed_handler(title_handler(proxy.clone(), Source::Main))
            .with_ipc_handler(ipc_handler(proxy.clone(), Source::Main))
            .with_new_window_req_handler(new_window_handler(proxy.clone(), Source::Main))
            .with_additional_browser_args(browser_args.clone())
            .build_as_child(&window)?;

        // 左侧菜单先于 bar 创建，保证标题栏叠在它上面
        let menu_view = WebViewBuilder::new_with_web_context(context)
            .with_background_color(ui::DARK_BG)
            .with_html(ui::menu_html(&icons, settings.compact))
            .with_bounds(ui::rect(
                0.0,
                ui::BAR_HEIGHT,
                ui::menu_width(settings.compact),
                h - ui::BAR_HEIGHT,
            ))
            .with_visible(false)
            .with_focused(false)
            .with_ipc_handler(ipc_handler(proxy.clone(), Source::Menu))
            .with_additional_browser_args(browser_args.clone())
            .build_as_child(&window)?;

        let bar = WebViewBuilder::new_with_web_context(context)
            .with_background_color(ui::DARK_BG)
            .with_html(ui::bar_html(ui::menu_width(settings.compact)))
            .with_bounds(ui::rect(0.0, 0.0, w, ui::BAR_HEIGHT))
            .with_focused(false)
            .with_ipc_handler(ipc_handler(proxy.clone(), Source::Bar))
            .with_additional_browser_args(browser_args.clone())
            .build_as_child(&window)?;

        // 首页模式 + 开启预载时，后台预载上次访问的站点（不可见），
        // 用户再点同一站点时直接切换过去。
        let preload_site = if settings.startup == StartupMode::Home && settings.preload_last {
            last_site.clone()
        } else {
            None
        };
        let mut preload = None;
        if let Some(site) = preload_site.as_ref() {
            let view = WebViewBuilder::new_with_web_context(context)
                .with_background_color(ui::DARK_BG)
                .with_url(site.clone())
                .with_bounds(ui::rect(0.0, ui::BAR_HEIGHT, w, h - ui::BAR_HEIGHT))
                .with_visible(false)
                .with_initialization_script(ui::preload_script(&init_script))
                .with_focused(false)
                .with_document_title_changed_handler(title_handler(proxy.clone(), Source::Preload))
                .with_ipc_handler(ipc_handler(proxy.clone(), Source::Preload))
                .with_new_window_req_handler(new_window_handler(proxy.clone(), Source::Preload))
                .with_additional_browser_args(browser_args)
                .build_as_child(&window)?;
            platform::install_blocker(&view);
            platform::install_fullscreen_handler(&view, proxy.clone(), Source::Preload);
            preload = Some(view);
        }

        platform::install_blocker(&content);
        platform::install_fullscreen_handler(&content, proxy.clone(), Source::Main);

        let menu = MenuState::new(settings.docked);
        Ok(Self {
            window,
            content,
            bar,
            menu_view,
            preload,
            preload_site,
            preload_title: String::new(),
            icons,
            settings,
            proxy,
            active: Source::Main,
            page_fullscreen: false,
            bar_shown: !settings.immersive,
            compact: settings.compact,
            menu,
            low_mem: false,
        })
    }

    pub fn start(&mut self) {
        self.apply_mode();
        if self.menu.visible() {
            self.set_active_site_current();
        }
        self.update_max_button();
        self.window.set_visible(true);
        let _ = self.content.focus();
    }

    pub fn handle(&mut self, event: Event<'_, UserEvent>, control_flow: &mut ControlFlow) {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => {
                if self.menu.poll_hide() {
                    self.sync_bounds();
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => self.exit(control_flow),
            Event::WindowEvent {
                event: WindowEvent::Focused(focused),
                ..
            } => {
                // 失焦时窗口按钮和标题变灰，贴近系统标题栏
                let _ = self.bar.evaluate_script(&format!(
                    "window.__vbSetActive&&window.__vbSetActive({focused})"
                ));
            }
            Event::WindowEvent {
                event: WindowEvent::Resized(_),
                ..
            } => self.on_resized(),
            Event::UserEvent(event) => self.on_user_event(event, control_flow),
            _ => {}
        }

        // 悬浮菜单的延迟收起：用事件循环定时器，不额外起线程
        if !matches!(*control_flow, ControlFlow::Wait) {
            return;
        }
        if let Some(deadline) = self.menu.hide_at {
            *control_flow = ControlFlow::WaitUntil(deadline);
        }
    }

    fn on_resized(&mut self) {
        let minimized = self.window.is_minimized();
        if minimized != self.low_mem {
            self.low_mem = minimized;
            let level = if minimized {
                MemoryUsageLevel::Low
            } else {
                MemoryUsageLevel::Normal
            };
            let _ = self.content.set_memory_usage_level(level);
        }
        if !minimized {
            self.sync_bounds();
        }
        self.update_max_button();
    }

    fn on_user_event(&mut self, event: UserEvent, control_flow: &mut ControlFlow) {
        match event {
            UserEvent::Action { source, action } => {
                if source.is_page() && source != self.active {
                    return;
                }
                self.on_action(action, control_flow);
            }
            UserEvent::Fullscreen { source, on } => {
                if source.is_page() && source != self.active {
                    return;
                }
                self.page_fullscreen = on;
                self.apply_mode();
            }
            UserEvent::Title { source, title } => {
                if source.is_page() && source != self.active {
                    if source == Source::Preload {
                        self.preload_title = title;
                    }
                    return;
                }
                self.on_page_title(title);
            }
            UserEvent::UpdateReady(res) => {
                // 先收起更新文字后的转圈，再根据结果显示提示
                let _ = self
                    .menu_view
                    .evaluate_script("window.__vbUpdateDone&&window.__vbUpdateDone()");
                // 用户确认升级并成功启动助手后退出主程序，让安装器接管
                if update::handle_result(res) {
                    *control_flow = ControlFlow::Exit;
                }
            }
            UserEvent::IconsUpdated(map) => {
                self.icons = map;
                let _ = self
                    .content
                    .evaluate_script(&ui::set_icons_script(&self.icons));
                let _ = self
                    .menu_view
                    .evaluate_script(&ui::set_menu_icons_script(&self.icons));
            }
        }
    }

    fn on_action(&mut self, action: Action, control_flow: &mut ControlFlow) {
        match action {
            Action::Navigate(url) => self.navigate(url),
            Action::Home => self.home(),
            Action::OpenSettings => self.open_settings(),
            Action::ShowBar => self.show_bar(),
            Action::HideBar => self.hide_bar(),
            Action::CheckUpdate => {
                // 已在检查时不会再发 UpdateReady，立即收回转圈，避免动画常驻
                if !update::start_check(self.proxy.clone(), true) {
                    let _ = self
                        .menu_view
                        .evaluate_script("window.__vbUpdateDone&&window.__vbUpdateDone()");
                }
            }
            Action::SetStartup(v) => {
                if let Some(mode) = StartupMode::parse(&v) {
                    self.settings.startup = mode;
                    self.settings.save();
                }
            }
            Action::SetPreload(on) => {
                self.settings.preload_last = on;
                self.settings.save();
            }
            Action::SetAdblock(on) => {
                self.settings.adblock = on;
                self.settings.save();
            }
            Action::Window(action) => self.window_action(action, control_flow),
            Action::Menu(action) => self.menu_action(action),
        }
    }

    fn navigate(&mut self, url: String) {
        sites::remember(&url);
        let hit_preload = self.preload.is_some()
            && self
                .preload_site
                .as_deref()
                .map(|s| sites::is_site_home(&url, s))
                .unwrap_or(false);
        if hit_preload {
            if let Some(p) = self.preload.take() {
                let _ = p.set_visible(true);
                let old = std::mem::replace(&mut self.content, p);
                self.active = Source::Preload;
                let _ = old.set_visible(false);
                drop(old);
                self.sync_bounds();
                let _ = self.content.focus();
                let title = std::mem::take(&mut self.preload_title);
                self.on_page_title(title);
            }
        } else {
            // 选择的不是预载站点：释放后台页面，正常加载
            self.preload = None;
            let _ = self.content.load_url(&url);
            let _ = self.content.focus();
        }
        self.set_active_site_for(&url);
        if self.menu.present == MenuPresent::Hover {
            self.menu.present = MenuPresent::Hidden;
            self.menu.cancel_hide();
            self.sync_bounds();
        }
    }

    fn home(&mut self) {
        let _ = self.content.load_html(&ui::launcher_html(&self.icons));
        let _ = self.content.focus();
        self.set_active_site("home");
        self.hide_hover_menu();
    }

    fn open_settings(&mut self) {
        let _ = self.content.load_html(&ui::settings_html(&self.settings));
        let _ = self.content.focus();
        self.set_active_site("home");
        self.hide_hover_menu();
    }

    fn hide_hover_menu(&mut self) {
        if self.menu.present == MenuPresent::Hover {
            self.menu.present = MenuPresent::Hidden;
            self.menu.cancel_hide();
            self.sync_bounds();
        }
    }

    fn on_page_title(&mut self, title: String) {
        let url = self.content.url().unwrap_or_default();
        sites::remember(&url);
        let short = ui::short_title(&url, &title);
        let _ = self.bar.evaluate_script(&format!(
            "window.__vbSetTitle&&window.__vbSetTitle({short:?})"
        ));
    }

    fn window_action(&mut self, action: WindowAction, control_flow: &mut ControlFlow) {
        match action {
            WindowAction::Minimize => platform::minimize(&self.window),
            WindowAction::Close => self.exit(control_flow),
            WindowAction::ToggleFullscreen => self.toggle_immersive(),
            WindowAction::ToggleMaximize => self.toggle_maximize(),
            WindowAction::Drag => {
                if self.fullscreen() {
                    return;
                }
                if self.window.is_maximized() {
                    // 只有真正拖动超过阈值才还原；单击标题栏保持最大化
                    let restore = platform::restore_rect(&self.window);
                    platform::drag_restore(&self.window, restore);
                } else {
                    platform::drag_window(&self.window, 0);
                }
            }
        }
    }

    fn toggle_immersive(&mut self) {
        self.page_fullscreen = false;
        let _ = self
            .content
            .evaluate_script("document.fullscreenElement&&document.exitFullscreen()");
        self.settings.immersive = !self.settings.immersive;
        self.settings.save();
        self.apply_mode();
        let _ = self.content.focus();
    }

    fn toggle_maximize(&mut self) {
        if self.fullscreen() {
            self.page_fullscreen = false;
            let _ = self
                .content
                .evaluate_script("document.fullscreenElement&&document.exitFullscreen()");
            self.settings.immersive = false;
            self.settings.save();
            self.apply_mode();
        } else if self.window.is_maximized() {
            let (x, y, w, h) = platform::restore_rect(&self.window);
            platform::set_window_placement(&self.window, false, Some((x, y, w, h)));
        } else {
            platform::set_window_placement(&self.window, true, None);
        }
        self.update_max_button();
    }

    fn menu_action(&mut self, action: MenuAction) {
        // 全屏时菜单和标题栏一样让位给视频：不显示、不占位、不响应悬停/点击。
        // 固定模式的状态保留，退出全屏后自动恢复。
        if self.fullscreen() {
            return;
        }
        match action {
            MenuAction::Hover => {
                // 点击模式未解除时，悬停一律不生效
                if !self.menu.click_mode && self.menu.present == MenuPresent::Hidden {
                    self.menu.present = MenuPresent::Hover;
                    self.menu.in_bar = true;
                    self.menu.in_menu = false;
                    self.menu.cancel_hide();
                    if self.settings.docked {
                        self.settings.docked = false;
                        self.settings.save();
                    }
                    self.sync_bounds();
                    self.set_active_site_current();
                    let _ = self.content.focus();
                }
            }
            MenuAction::Click => {
                if self.menu.present == MenuPresent::Docked {
                    self.menu.present = MenuPresent::Hidden;
                    self.menu.click_mode = false;
                } else {
                    self.menu.present = MenuPresent::Docked;
                    self.menu.click_mode = true;
                }
                self.menu.in_bar = true;
                self.menu.cancel_hide();
                self.settings.docked = self.menu.docked();
                self.settings.save();
                self.sync_bounds();
                self.set_active_site_current();
            }
            MenuAction::ZoneEnter => {
                self.menu.in_bar = true;
                self.menu.cancel_hide();
            }
            MenuAction::ZoneLeave => {
                self.menu.in_bar = false;
                self.menu.schedule_hide();
            }
            MenuAction::Enter => {
                self.menu.in_menu = true;
                self.menu.cancel_hide();
            }
            MenuAction::Leave => {
                self.menu.in_menu = false;
                self.menu.schedule_hide();
            }
            MenuAction::ToggleLayout => {
                self.compact = !self.compact;
                self.settings.compact = self.compact;
                self.settings.save();
                let _ = self.menu_view.evaluate_script(&format!(
                    "window.__vbSetCompact&&window.__vbSetCompact({})",
                    self.compact
                ));
                let _ = self.bar.evaluate_script(&format!(
                    "window.__vbSetMenuWidth&&window.__vbSetMenuWidth({})",
                    ui::menu_width(self.compact)
                ));
                self.sync_bounds();
            }
        }
    }

    fn fullscreen(&self) -> bool {
        self.settings.immersive || self.page_fullscreen
    }

    fn apply_mode(&mut self) {
        if self.fullscreen() {
            self.window
                .set_fullscreen(Some(Fullscreen::Borderless(None)));
            self.bar_shown = false;
            let _ = self.bar.set_visible(false);
            // 悬浮菜单直接收起；固定菜单只隐藏，退出全屏后恢复占位
            if self.menu.present == MenuPresent::Hover {
                self.menu.present = MenuPresent::Hidden;
                self.menu.cancel_hide();
            }
        } else {
            self.window.set_fullscreen(None);
            self.window.set_maximized(true);
            self.bar_shown = true;
            let _ = self.bar.set_visible(true);
        }

        self.sync_bounds();
        let _ = self.bar.evaluate_script(&format!(
            "window.__vbSetFullscreen&&window.__vbSetFullscreen({})",
            self.fullscreen()
        ));
    }

    fn show_bar(&mut self) {
        if !self.fullscreen() || self.bar_shown {
            return;
        }
        self.bar_shown = true;
        let _ = self.bar.set_visible(true);
        self.sync_bounds();
    }

    fn hide_bar(&mut self) {
        if !self.fullscreen() || !self.bar_shown {
            return;
        }
        self.bar_shown = false;
        let _ = self.bar.set_visible(false);
        self.sync_bounds();
    }

    fn sync_bounds(&self) {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let scale = self.window.scale_factor();
        let w = size.width as f64 / scale;
        let h = size.height as f64 / scale;
        let fullscreen = self.fullscreen();
        let mw = ui::menu_width(self.compact);
        // 全屏时菜单不占位，视频铺满整个窗口
        let left = if !fullscreen && self.menu.docked() && self.menu.visible() {
            mw
        } else {
            0.0
        };

        if fullscreen {
            let _ = self.content.set_bounds(ui::rect(left, 0.0, w - left, h));
            if self.bar_shown {
                let _ = self.bar.set_bounds(ui::rect(0.0, 0.0, w, ui::BAR_HEIGHT));
                let _ = self.bar.set_visible(true);
            } else {
                let _ = self.bar.set_visible(false);
            }
        } else {
            let _ = self.content.set_bounds(ui::rect(
                left,
                ui::BAR_HEIGHT,
                w - left,
                h - ui::BAR_HEIGHT,
            ));
            let _ = self.bar.set_bounds(ui::rect(0.0, 0.0, w, ui::BAR_HEIGHT));
            let _ = self.bar.set_visible(true);
        }

        let top = if !fullscreen || self.bar_shown {
            ui::BAR_HEIGHT
        } else {
            0.0
        };
        let _ = self.menu_view.set_bounds(ui::rect(0.0, top, mw, h - top));
        let _ = self
            .menu_view
            .set_visible(!fullscreen && self.menu.visible());
    }

    fn update_max_button(&self) {
        let _ = self.bar.evaluate_script(&format!(
            "window.__vbSetMaximized&&window.__vbSetMaximized({})",
            self.window.is_maximized()
        ));
    }

    fn set_active_site_current(&self) {
        let url = self.content.url().unwrap_or_default();
        self.set_active_site_for(&url);
    }

    fn set_active_site_for(&self, url: &str) {
        let key = if url.is_empty() || url.starts_with("about:") || url.starts_with("data:") {
            "home"
        } else {
            sites::for_url(url).map(|s| s.key).unwrap_or("")
        };
        self.set_active_site(key);
    }

    fn set_active_site(&self, key: &str) {
        let _ = self.menu_view.evaluate_script(&format!(
            "window.__vbSetActiveSite&&window.__vbSetActiveSite({key:?})"
        ));
    }

    fn exit(&mut self, control_flow: &mut ControlFlow) {
        sites::remember(&self.content.url().unwrap_or_default());
        *control_flow = ControlFlow::Exit;
    }
}

fn browser_args() -> String {
    let mut args = String::from(
        "--autoplay-policy=no-user-gesture-required \
         --disable-features=CalculateNativeWinOcclusion \
         --disk-cache-size=536870912",
    );
    if let Ok(port) = std::env::var("VIDEOBOX_CDP_PORT") {
        args.push_str(&format!(
            " --remote-debugging-port={port} --remote-allow-origins=*"
        ));
    }
    args
}

fn ipc_handler(
    proxy: EventLoopProxy<UserEvent>,
    source: Source,
) -> impl Fn(wry::http::Request<String>) + 'static {
    move |req| {
        let msg = req.body().trim();
        if let Some(action) = ipc::parse(source, msg) {
            let _ = proxy.send_event(UserEvent::Action { source, action });
        }
    }
}

fn title_handler(proxy: EventLoopProxy<UserEvent>, source: Source) -> impl Fn(String) + 'static {
    move |title| {
        let _ = proxy.send_event(UserEvent::Title { source, title });
    }
}

fn new_window_handler(
    proxy: EventLoopProxy<UserEvent>,
    source: Source,
) -> impl Fn(String, NewWindowFeatures) -> NewWindowResponse + 'static {
    move |url, _features| {
        let _ = proxy.send_event(UserEvent::Action {
            source,
            action: Action::Navigate(url),
        });
        NewWindowResponse::Deny
    }
}
