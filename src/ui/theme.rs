use crate::canvas::{Color, rgb};

pub struct Theme {
    pub strip: Color,
    pub bar: Color,
    pub field: Color,
    pub line: Color,
    pub text: Color,
    pub soft: Color,
    pub hover: Color,
    pub press: Color,
    pub accent: Color,
    pub accent_soft: Color,
    pub warn: Color,
    pub shadow: Color,
}

pub const LIGHT: Theme = Theme {
    strip: rgb(0xe4e4e2),
    bar: rgb(0xf8f8f7),
    field: rgb(0xffffff),
    line: rgb(0xd6d6d3),
    text: rgb(0x1d1d20),
    soft: rgb(0x66666e),
    hover: [0, 0, 0, 16],
    press: [0, 0, 0, 32],
    accent: rgb(0x2c7a57),
    accent_soft: [0x2c, 0x7a, 0x57, 64],
    warn: rgb(0xb4552d),
    shadow: [0, 0, 0, 52],
};

pub const DARK: Theme = Theme {
    strip: rgb(0x18191a),
    bar: rgb(0x292a2d),
    field: rgb(0x1e1f21),
    line: rgb(0x3e3f43),
    text: rgb(0xececee),
    soft: rgb(0x9c9da3),
    hover: [255, 255, 255, 20],
    press: [255, 255, 255, 38],
    accent: rgb(0x5cb98f),
    accent_soft: [0x5c, 0xb9, 0x8f, 84],
    warn: rgb(0xe08a5e),
    shadow: [0, 0, 0, 120],
};

fn setting(schema: &str, key: &str) -> Option<String> {
    let output = std::process::Command::new("gsettings").args(["get", schema, key]).output().ok()?;

    Some(String::from_utf8_lossy(&output.stdout).trim().trim_matches('\'').to_string())
}

pub fn prefers_dark() -> bool {
    setting("org.gnome.desktop.interface", "color-scheme").is_some_and(|value| value == "prefer-dark")
}

pub fn window_buttons() -> String {
    let layout = setting("org.gnome.desktop.wm.preferences", "button-layout").filter(|layout| layout.contains("close"));

    layout.unwrap_or_else(|| "appmenu:minimize,maximize,close".to_string())
}
