#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! VideoBox：基于 WebView2 的极简视频站壳。
//!
//! 模块划分：
//! - [`app`]      事件循环、窗口状态机、WebView 生命周期
//! - [`ui`]       内嵌 HTML/JS 模板与渲染
//! - [`sites`]    受支持站点的单一事实源
//! - [`platform`] Windows 窗口/WebView2 平台操作
//! - [`net`]      共用的 WinHTTP 客户端
//! - [`update`]   GitHub Release 自动更新
//! - [`icons`]    站点图标抓取与缓存
//! - [`ipc`]      前端命令解析
//! - [`settings`]/[`config`] 设置与存储路径

mod app;
mod config;
mod icons;
mod ipc;
mod net;
mod platform;
mod settings;
mod sites;
mod ui;
mod update;
mod util;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

use tao::event_loop::EventLoopBuilder;
use tao::window::WindowBuilder;
use wry::WebContext;

use app::{App, UserEvent};

fn main() -> anyhow::Result<()> {
    // 更新相关的命令行模式：在创建界面、单实例互斥量之前处理
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--apply-update") => update::helper_main(&args[2..]),
        Some("--check-update") => update::cli_check(),
        Some("--download-update") => update::cli_download(),
        _ => {}
    }

    // --cdp <port> / --cdp=<port>：等价于 VIDEOBOX_CDP_PORT，方便快捷方式直接带调试口启动
    config::set_cli_cdp_port(config::cdp_arg(&args).map(|port| port.to_string()));

    platform::ensure_single_instance();

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("VideoBox")
        .with_decorations(false)
        .with_inner_size(tao::dpi::PhysicalSize::new(1280, 720))
        .with_maximized(true)
        // 等所有 WebView 建好再显示，避免启动时白底闪烁
        .with_visible(false)
        .build(&event_loop)?;

    platform::set_window_icon(&window);
    platform::set_dark_window_background(&window);

    // 所有 WebView 共享同一个持久化 profile；context 需要活到事件循环结束。
    let mut context = WebContext::new(Some(config::profile_dir()));
    let mut app = App::new(window, &mut context, &event_loop)?;
    app.start();

    update::cleanup_stale();
    update::start_startup_check(event_loop.create_proxy());
    icons::refresh_async(event_loop.create_proxy());

    event_loop.run(move |event, _, control_flow| app.handle(event, control_flow));
}
