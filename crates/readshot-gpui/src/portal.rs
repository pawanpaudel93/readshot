//! The desktop's color scheme on Linux. GPUI reads it too, but takes a
//! desktop without a preference, or without an answer, for a light one.

use ashpd::desktop::settings::{ColorScheme, Settings};
use futures::StreamExt;

use crate::theme::Mode;

fn mode(scheme: ColorScheme) -> Mode {
    match scheme {
        ColorScheme::PreferDark => Mode::Dark,
        ColorScheme::PreferLight => Mode::Light,
        ColorScheme::NoPreference => Mode::None,
    }
}

/// Tells the scheme now and whenever it changes.
pub(crate) async fn watch_color_scheme(tell: impl Fn(Mode)) -> ashpd::Result<()> {
    let settings = Settings::new().await?;
    let mut changes = settings.receive_color_scheme_changed().await?;
    tell(mode(settings.color_scheme().await?));
    while let Some(scheme) = changes.next().await {
        tell(mode(scheme));
    }
    Ok(())
}
