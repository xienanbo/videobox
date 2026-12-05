//! 前端通过 `window.ipc.postMessage` 发来的命令解析。
//!
//! 三个界面（内容页、左侧菜单、标题栏）共用一套字符串协议，但各自只接受
//! 自己会发出的命令，避免某个页面误触发窗口操作。

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    Main,
    Preload,
    Menu,
    Bar,
}

impl Source {
    /// 内容页面（主页面或预载页）：只有当前活动页的命令有效。
    pub fn is_page(self) -> bool {
        matches!(self, Source::Main | Source::Preload)
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Action {
    Navigate(String),
    Home,
    OpenSettings,
    ShowBar,
    HideBar,
    CheckUpdate,
    SetStartup(String),
    SetPreload(bool),
    SetAdblock(bool),
    Window(WindowAction),
    Menu(MenuAction),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WindowAction {
    Minimize,
    Close,
    ToggleFullscreen,
    ToggleMaximize,
    Drag,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MenuAction {
    Hover,
    Click,
    ZoneEnter,
    ZoneLeave,
    Enter,
    Leave,
    ToggleLayout,
}

pub fn parse(source: Source, msg: &str) -> Option<Action> {
    let action = match msg {
        "home" => Action::Home,
        "settings:open" => Action::OpenSettings,
        "update:check" => Action::CheckUpdate,
        "bar:show" => Action::ShowBar,
        "bar:hide" => Action::HideBar,
        "win:min" => Action::Window(WindowAction::Minimize),
        "win:close" => Action::Window(WindowAction::Close),
        "win:fullscreen" => Action::Window(WindowAction::ToggleFullscreen),
        "win:maximize" => Action::Window(WindowAction::ToggleMaximize),
        "win:drag" => Action::Window(WindowAction::Drag),
        "menu:hover" => Action::Menu(MenuAction::Hover),
        "menu:click" => Action::Menu(MenuAction::Click),
        "menu:zone" => Action::Menu(MenuAction::ZoneEnter),
        "menu:zone-leave" => Action::Menu(MenuAction::ZoneLeave),
        "menu:enter" => Action::Menu(MenuAction::Enter),
        "menu:leave" => Action::Menu(MenuAction::Leave),
        "menu:toggle-layout" => Action::Menu(MenuAction::ToggleLayout),
        _ => prefixed(msg)?,
    };
    accepted(source, &action).then_some(action)
}

fn prefixed(msg: &str) -> Option<Action> {
    if let Some(url) = msg.strip_prefix("nav:") {
        Some(Action::Navigate(url.to_string()))
    } else if let Some(v) = msg.strip_prefix("settings:startup:") {
        Some(Action::SetStartup(v.to_string()))
    } else if let Some(v) = msg.strip_prefix("settings:preload:") {
        Some(Action::SetPreload(v == "1"))
    } else {
        msg.strip_prefix("settings:adblock:")
            .map(|v| Action::SetAdblock(v == "1"))
    }
}

fn accepted(source: Source, action: &Action) -> bool {
    use Action::*;
    use MenuAction as M;
    use WindowAction as W;

    match source {
        Source::Main | Source::Preload => matches!(
            action,
            Navigate(_)
                | Home
                | OpenSettings
                | ShowBar
                | CheckUpdate
                | SetStartup(_)
                | SetPreload(_)
                | SetAdblock(_)
        ),
        Source::Menu => matches!(
            action,
            Navigate(_)
                | Home
                | OpenSettings
                | CheckUpdate
                | Menu(M::Enter | M::Leave | M::ToggleLayout)
        ),
        Source::Bar => matches!(
            action,
            Navigate(_)
                | Home
                | CheckUpdate
                | HideBar
                | Window(
                    W::Minimize | W::Close | W::ToggleFullscreen | W::ToggleMaximize | W::Drag
                )
                | Menu(M::Hover | M::Click | M::ZoneEnter | M::ZoneLeave)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_page_commands() {
        assert_eq!(
            parse(Source::Main, "nav:https://v.qq.com"),
            Some(Action::Navigate("https://v.qq.com".into()))
        );
        assert_eq!(parse(Source::Main, "home"), Some(Action::Home));
        assert_eq!(parse(Source::Preload, "bar:show"), Some(Action::ShowBar));
        assert_eq!(
            parse(Source::Main, "settings:adblock:0"),
            Some(Action::SetAdblock(false))
        );
        assert_eq!(parse(Source::Main, "unknown:thing"), None);
    }

    #[test]
    fn enforces_surface() {
        // 内容页不能操作窗口
        assert_eq!(parse(Source::Main, "win:close"), None);
        // 菜单只接受菜单相关命令
        assert_eq!(
            parse(Source::Menu, "menu:toggle-layout"),
            Some(Action::Menu(MenuAction::ToggleLayout))
        );
        assert_eq!(parse(Source::Menu, "menu:hover"), None);
        assert_eq!(
            parse(Source::Bar, "menu:hover"),
            Some(Action::Menu(MenuAction::Hover))
        );
        assert_eq!(parse(Source::Bar, "settings:open"), None);
    }

    #[test]
    fn skips_empty_nav_payload() {
        assert_eq!(
            parse(Source::Bar, "nav:"),
            Some(Action::Navigate(String::new()))
        );
    }
}
