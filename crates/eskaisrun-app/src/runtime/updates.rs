//! Asks GitHub which version is the latest.

use std::{sync::Arc, thread};

use eskaisrun_core::settings::release_version;
use eskaisrun_platform::windows::web::{open_url, redirect_target};

use super::{AppEvent, EventSink};

const HOST: &str = "github.com";
const RELEASES: &str = "/p-otero/eskaisrun/releases";

/// Starts a check. The answer arrives as [`AppEvent::UpdateChecked`].
#[derive(Clone)]
pub(crate) struct UpdateChecker(pub(super) Arc<dyn Fn() + Send + Sync>);

impl UpdateChecker {
    pub(crate) fn new(ui_events: EventSink) -> Self {
        Self(Arc::new(move || {
            // A check is rare and can take seconds, so its thread only lives as long as it does.
            let answers = ui_events.clone();
            let started = thread::Builder::new()
                .name("eskaisrun-update-check".to_owned())
                .spawn(move || answers.send(AppEvent::UpdateChecked(latest_version())));
            if let Err(error) = started {
                ui_events.send(AppEvent::UpdateChecked(Err(error.to_string())));
            }
        }))
    }

    pub(crate) fn check(&self) {
        (self.0)();
    }
}

fn latest_version() -> Result<String, String> {
    // This address redirects to the page of the latest release, whose last part is its tag.
    version_in(&redirect_target(HOST, &format!("{RELEASES}/latest"))?)
}

fn version_in(address: &str) -> Result<String, String> {
    address
        .rsplit_once("/releases/tag/")
        .and_then(|(_, tag)| release_version(tag))
        .ok_or_else(|| "There is no published version".to_owned())
}

/// Open the page to download a version from.
///
/// # Errors
/// Returns an error when no browser opens.
pub(crate) fn open_download_page(version: &str) -> Result<(), String> {
    open_url(&format!("https://{HOST}{RELEASES}/tag/v{version}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_is_the_tag_of_the_release_page() {
        let page = |tag: &str| version_in(&format!("https://github.com/a/b/releases/{tag}"));
        assert_eq!(page("tag/v0.3.0"), Ok("0.3.0".to_owned()));
        assert!(page("").is_err());
        assert!(page("tag/nightly").is_err());
    }
}
