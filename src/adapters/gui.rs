//! Dioxus is the single results/statistics UI. Desktop loads the same local DB as the CLI.
mod app;
mod branding;
mod notices;
mod balance_settings;
mod management;
mod locale;
pub use app::App;
mod tables;
mod game;
mod teams;
mod tactics;
mod manager_office;
mod matchup_lab;

pub const LIVE_HEAD: &str = concat!(
    "<script>",
    include_str!("gui/game/presentation.js"),
    "</script><script>",
    include_str!("gui/manager_office/player_picker.js"),
    "</script>",
);

#[cfg(feature = "desktop")]
pub fn launch() {
    use dioxus::desktop::{Config, LogicalSize};
    let window = branding::window_builder()
        .with_title("SABERBB — Game & Statistics")
        .with_inner_size(LogicalSize::new(1440.0, 960.0));
    let config = Config::new()
        .with_window(window)
        .with_menu(None)
        .with_custom_head(LIVE_HEAD.into());
    #[cfg(target_os = "macos")]
    let config = config.with_on_window(|_, _| branding::set_dock_icon());
    dioxus::LaunchBuilder::desktop().with_cfg(config).launch(app::App);
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|e| e.to_string())?.map_err(|e| format!("{e:#}"))
}

#[cfg(feature = "gui-tests")]
mod harness;
#[cfg(feature = "gui-tests")]
pub use harness::{snapshot_database, snapshot_management, snapshot_live, snapshot_office};
