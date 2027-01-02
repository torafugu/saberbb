use base64::{Engine, engine::general_purpose::STANDARD};
use std::sync::LazyLock;

const ICON_PNG: &[u8] = include_bytes!("../../../assets/saberbb.png");

pub(super) fn icon_src() -> &'static str {
    static SRC: LazyLock<String> =
        LazyLock::new(|| format!("data:image/png;base64,{}", STANDARD.encode(ICON_PNG)));
    SRC.as_str()
}

#[cfg(feature = "desktop")]
pub(super) fn window_builder() -> dioxus::desktop::WindowBuilder {
    let builder = dioxus::desktop::WindowBuilder::new();
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    let builder = {
        use dioxus::desktop::tao::window::Icon;
        use image::{ImageFormat, imageops::FilterType};

        const SIZE: u32 = 64;
        let pixels = image::load_from_memory_with_format(ICON_PNG, ImageFormat::Png)
            .expect("decode the SaberBB icon")
            .resize_exact(SIZE, SIZE, FilterType::Lanczos3)
            .into_rgba8();
        let icon = Icon::from_rgba(pixels.into_raw(), SIZE, SIZE).expect("create the window icon");
        builder.with_window_icon(Some(icon))
    };
    builder
}

#[cfg(all(feature = "desktop", target_os = "macos"))]
pub(super) fn set_dock_icon() {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let main_thread = MainThreadMarker::new().expect("set the Dock icon on the main thread");
    let data = NSData::with_bytes(ICON_PNG);
    let icon =
        NSImage::initWithData(NSImage::alloc(), &data).expect("decode the SaberBB Dock icon");
    // AppKit requires a non-nil image here.
    unsafe { NSApplication::sharedApplication(main_thread).setApplicationIconImage(Some(&icon)) };
}
